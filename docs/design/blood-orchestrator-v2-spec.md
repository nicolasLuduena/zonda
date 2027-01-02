# Blood Orchestrator V3 — Standalone Architecture & Zonda Integration Specification

- **Status:** Design Specification (Implementation-Grade — **V3 Final: 27-Item Neon High × Fable 5.2 High Adversarial Audit Signed-Off**)
- **Reference Baseline:** `pingdotgg/t3code` Orchestrator V2 (`92081c37`) + 25-dossier market, systems, and Blood `0.0.25` compiler/runtime synthesis (`r01`–`r25`: Orca, Paseo, Herdr, Emdash, Paradev/Superset, OpenChamber, Intent, Conductor, Crystal/Vibe Kanban/1Code, Gas Town/Beads, Claude Code/Codex, OpenHands/Devin/Roo/Cline, Cursor/Windsurf/Zed/ACP, Temporal/Restate/DBOS/Inngest, Blood `0.0.25` compiler & runtime probes)
- **Target Runtime:** Blood `0.0.25` (`tools/blood`, upstream commit `427981f4`), pure-Blood `bsqlite` (`pkg/vendor/bsqlite`), pure-Blood `schedule` (`pkg/vendor/schedule`), zero C FFI in all `orch.*` library packages (optional OS-confined `ConfinedFs` lives strictly at the host / opt-in `.Libc` boundary)
- **Primary Adopter:** Zonda (`apps/zondad` subagent architecture over `zonda.acp`, `pkg/snapshots`, `pkg/skills`, and Zonda's MCP/edit gate)

---

## 1. Executive Thesis & Core Invariants

This orchestrator is not a prompt loop around an LLM SDK; it is a **single-writer, event-and-projection-coupled, transactional control plane** that turns multi-provider, multi-agent execution (with streaming, interruption, crash recovery, subagent trees, join groups, durable waits, mandatory budgets, loop detection, fail-closed approvals, attention triage, workspace sagas, overlap-aware checkpoints, forking, artifacts, cache-aware compaction, and single-home multi-host federation) into deterministic state transitions backed by SQLite.

Building this architecture in Blood `0.0.25` preserves **16 load-bearing invariants** while leveraging Blood's verified compiler and runtime strengths: **linear typestates** (`ClaimedRun` → `BarrierReceipt` → `DispatchedRun`, `HumanAuthority`, `StepPermit`, `ExitProof`, `NoLocks`/`ThreadHeld`, `std.crypto.Secret<std.bytes.Bytes>`), algebraic services (`shareable service` / `layer`), closed enums (zero `dyn`, zero stored capturing closures), `std.Redacted<str>` / `UntrustedText`, `verify.Model` model checking, `std.sim.SimDisk` power-cut sweeps, `BLOOD_RT_LOCKDEP=1`, and `bsqlite`'s verified pure-Blood SQL subset.

| # | Core Invariant | Origin / Evidence | Why It Is Load-Bearing |
|---|---|---|---|
| **I-1** | **Single-TX 5-Artifact Atomic Commit + Ordered Post-Commit Publish** | `T3/EventSink.ts`, `ProjectionStore.ts`; R24, R25 | Receipt reservation (`ON CONFLICT DO NOTHING RETURNING`), event append, authoritative projection mutation (including `attention_items`), unsettled-effect cancellation, and new effect outbox enqueue happen in **one** SQLite transaction inside the single `StoreWriter` actor task (`PRAGMA synchronous = FULL` for all acknowledged durable commits; `NORMAL` strictly for streaming text chunks). Immediately after `COMMIT`, events broadcast in exact `sequence` order and repeatable cap-1 wake channels signal affected outbox lanes. |
| **I-2** | **Authoritative Projections + Bounded Prunable Event Log** | `T3/ProjectionMaintenance.ts`; R25 | Projections (`threads`, `runs`, `turn_items`, `delegated_tasks`, `runtime_requests`, `attention_items`, `spawn_groups`, `thread_holds`, `budget_scopes`, `effect_runnable_heads`, `thread_search_docs`/`thread_search_fts`) are the sole source of truth for runtime decisions; old events are bounded and pruned. `event-log-pruned-through` is persisted **before** deleting events so stale cursors deterministically resync from snapshot. |
| **I-3** | **Strict Non-Reentrant Total Lock Hierarchy + Compile-Time Witness** | `T3/Orchestrator.ts`, `KeyedLock.ts`; R17, R23 P2 | Locks are acquired strictly in order `deletion → messageIntake → parentThread (ancestor) → childThread (descendant)`. Root-level acquisitions require moving `NoLocks` (`lock_thread` → `ThreadHeld`, `unlock_thread` → `NoLocks`), so code holding only a `ThreadHeld` has no `NoLocks` to start a root acquisition (compile-time `use_after_move`/missing-token check); nested ancestor→descendant locking uses `lock_descendant(h, child_id, child_depth)` with runtime rank check (`LockRankViolation`, `BLOOD_RT_LOCKDEP=1`). Lateral extension operations hold at most **one** thread lock and release before waking another thread. |
| **I-4** | **4-Lane Transactional Outbox with Causal Per-Thread FIFO + 4 Explicit Bypasses** | `T3/EffectWorker.ts`, `EffectOutbox.ts`; R20 D1 | Side effects execute asynchronously across 4 bounded lanes (`control`, `turns`, `titles`, `housekeeping`) with `soft_slots`, `hard_in_flight_cap`, and `soft_slot_release_after`. Causal ordering checks every `running` row (any `seq_order`) and every earlier `pending` row on the same thread, except for **4** proven bypasses: (1) `ThreadTitleGenerate` isolates to `Titles` only, (2) `ProviderThreadRollback` with `restore_files = 0` bypasses `CheckpointCapture`, (3) `ProviderTurnInterrupt` bypasses `ProviderTurnSteer`, (4) `RuntimeRequestRespond` bypasses `ProviderTurnSteer` (capability-gated, `admission_class = Interrupt`) so human approvals never deadlock behind a slow steer. |
| **I-5** | **No In-Process Lease Theft; Deterministic Process-Loss Split & Crash-Loop Triage** | `T3/EffectOutbox.ts`; R16 G4–G5 | In-process worker slots never steal another live task's running effect on a wall-clock lease timeout. `attempt_count` increments at **claim time** (refunded on clean shutdown). Startup `reconcileAfterProcessLoss` cancels both `pending` and `running` rows of the **7 `PROCESS_BOUND`** kinds, requeues `running → pending` for the **17 `REPLAY_SAFE`** kinds (or settles `failed` with `failure_class = 'crash_loop'` if `attempt_count >= max_attempts`), and leaves `failed` rows retained until explicit human `RedriveEffect` (fresh `seq_order`, replay-safe only) or `DismissEffect`. `ObligationUndo` is exempt from stop cancellation. |
| **I-6** | **Prompt-Dispatch Barrier, Linear Delivery Typestate & Bounded Continuation** | `T3/ProviderRuntimeRecoveryService.ts`; R23 P1, R24 P3 | `prompt_dispatched_at` is committed durably (`synchronous = FULL`) **before** prompt bytes cross to the provider, enforced at compile time by the sealed `orch.store` linear typestate **`ClaimedRun → BarrierReceipt → DispatchedRun | RefusedRun`** (`DispatchedRun` has no retry method). Only explicit `RefusedBeforePrompt` (`NotSent { refused, retryable, .. }`) may rewind after dispatch (recording `attempt.status = 'refused'`); `OutcomeUnknown` / `TransportClosed` holds with `queue_held = 1` + durable `thread_holds`. Accepted runs with strong refs resume up to `MAX_CONTINUATION_CHAIN = 3` (`MAX_USAGE_LIMIT_CHAINS = 5`). |
| **I-7** | **CAS Gates & Stored-State-Wins Merges Inside Commit TX** | `T3/EventSink.ts`, `RunExecutionService.ts` | Every provider ingestion, finalization, or artifact/compaction commit executes inside a transaction guarded by `writeIfRunCurrent`, `writeIfProviderThreadOwner`, `guardPendingRequestCancellations`, `keepRecordedAnswer`, `keepNewerContextUsage` (cumulative deltas), and `updateDelegatedCompletionOnly`. |
| **I-8** | **Durable Cohort Delivery, Join Groups, Thread Holds & `workState` Derivation** | `T3/Orchestrator.ts`, `subagentProjection.ts`; R01, R16, R17, R25 D1/D4 | Delegated completions batch into generation-fenced parent cohorts gated by `spawn_groups` (`Each | All | Any | Quorum` + mandatory deadline) and capped at **4,000 tokens** (spilling > 8 KiB outputs to `artifacts`). `workState` (`Idle | Working | WaitingForChildren | ResultAvailable`) accounts for non-held queued runs, `usage_limit_resume_at`, armed `durable_waits`, and **`thread_holds`** (fixing held agent-authored runs and persisted native child work) so a parent never receives premature or stale results. |
| **I-9** | **3-Lane Sparse Integer Queue Ordering & Refusal-Without-Eviction** | `T3/QueuedRunOrder.ts`; R08 P6, R20 P5 | Queued runs partition into 3 lanes (`completion`, `notification`, `message`) via exact `i64` spacing (`QUEUE_GAP = 2_000_000`) and capture `requested_modes`/`requested_model` at enqueue. Queue overflow returns `RejectedWithoutReceipt(QueueFull)` — **never silently evicting** queued messages or watchers. |
| **I-10** | **Server-Verified Authority, Linear `HumanAuthority`, Fail-Closed Policy & Monotonic Narrowing** | `T3/DispatchModeLimit.ts`; R14 P2, R20 P2–P3, R23 P4, R25 D3 | Authority comes strictly from server-verified `AuthContext` (`Human | Agent | System | Peer | Extension`). Approvals, gate waivers, policy edits, budget raises, and automation resumes require a linear `HumanAuthority` token. Policy rules evaluate inside the writer before creating attention cards (`Deny > Ask > Allow`; `OnTimeout` has NO `Allow` variant). Child `CapabilityProfile` layers intersect monotonically (`UnknownTarget` refused). Only `Human` (or authorized parent follow-up) clears `stop_requested`. |
| **I-11** | **Capability-Driven, Fail-Closed Provider Session Transitions & Native Governance** | `T3/ProviderSessionTransitionPolicy.ts`; R13 P1–P4, R15 P4 | Pure `decide_provider_session_transition` evaluates every changed dimension independently and returns max severity (`Reject > CreateWithHandoff > RestartAndResume > SwitchModelInSession > Reuse`). `NativeChildPolicy` (`Disabled \| ObserveOnly \| Bounded`) governs vendor-native subagents, mirrors them read-only into `native_child_runs`, attributes native approvals, and prevents double-counting native descendant costs. |
| **I-12** | **Subscribe-Before-Highwater, Per-Start Resume Cursors & Separate `FleetAttention` Stream** | `T3/LiveStreamBudget.ts`; R20 §3.8, R21 G1–G2 | Live subscribers attach *before* reading snapshot high-water. Every process start appends to `event_log_runs (ordinal, log_run_id, started_after)` so clients resume with `(log_run_id, sequence)` and force snapshot resync on backup rollback. High-volume transcripts and `CommandOutputHub` (64 KiB ring) never starve approvals because `FleetAttention` streams on an independent, latest-per-key conflating `LiveStreamBudget`. |
| **I-13** | **Single Home Per Thread & Honest Remote Uncertainty** | R02 P5, R03 P5, R21 P2–P4 | Every thread has exactly one home `EnvironmentId`; only its home `StoreWriter` mutates it. Non-home machines store references (`ChildRef.Remote`) and pull-only observations (`remote_children`), never replicated writable copies. Silence, timeout, sleep, or dropped link never settles, resends, or locally falls back remote work. Peer identity is verified before sending credentials; no cross-host secret value ever enters SQLite, logs, receipts, or retry queues. |
| **I-14** | **Deterministic Termination, Mandatory Hierarchical Budgets & Global Kill-Switch** | R12 P6, R14 P1/P5, R17 P2, R19 P2/P4–P5, R25 C4 | Every automatic run/spawn debits a mandatory finite `BudgetScope` tree (exact turns, lifetime spawns, tool calls, wall ms always enforced; tokens/micro-USD charged by cumulative deltas where unknown is never zero; 80% notice / 95% wrap-up / 100% latch / stop). Every live run is guarded by deterministic `ProgressGuard` (periods 1–4, empty turns, compaction loops, nudge-once-then-stop). Durable `orch_meta.automation_paused` halts all unattended launches and is checked *before* startup recovery launches anything. |
| **I-15** | **Context & Fork Safety: No Blind Handoff Resend, Immutable Fork Lineage & Reference Boundaries** | R22 P1–P5 | A `context_transfers` row in `uncertain` status is **never** resent to the same native session (`delivery_native_ref <> ?` SQL guard). No parent rollback, compaction, or deletion alters what an existing fork reads (`thread_history_members` FK-pinned to `runs`, `runs.rolled_back_at`). No tool result or wake carries an unbounded body: outputs `> 8 KiB` spill to versioned `artifacts`, and cohort wakes cap at `4,000` tokens. |
| **I-16** | **Strict Extension Isolation via Command & Event Cursor Seam** | R04 P3–P6, R16, R25 C1 | Only `orch.store` writes `orch.db`. First-class extensions (`orch.schedule`, `orch.workgraph`, `orch.candidates`, `orch.panels`, `orch.teams`, `orch.landing`, `orch.remote`, `orch.telemetry`) own their own `bsqlite` DB, consume the versioned Core Event Catalogue via `EventsSince(cursor)` (rebuilding from snapshot list reads if pruned), commit local intent + deterministic `stable_command_id` before calling core commands, coordinate via `thread_holds`/`due_timers`/`EffectKind.Ext { name }`, and provide only additive `LaunchPatch`es and deny-only `PolicyVerdict`s. |

---

## 2. Standalone Blood Library Architecture & Package DAG

### 2.1 Package Decomposition & Dependency DAG

The library is organized into a lean **4-package Core Kernel** (`orch.core`, `orch.store`, `orch.mcp`, `orch.runtime`) plus **first-class Extension Packages** built strictly on Invariant I-16 (zero SQL injection into `orch.db`). Following Zonda's `docs/blood/adr/0002-repo-layout.md` and `docs/adr/0001-crate-dag-and-boundaries.md`, **zero C FFI** is permitted anywhere in `orch.*`.

```mermaid
flowchart TD
    Core["orch.core (caps: [], CI-verified empty needs)<br/>IDs, domain types, linear typestates & witnesses,<br/>Policy/Attention/Join/Budget/ProgressGuard/Transition/Claim/Bisect kernels,<br/>QueuedRunOrder, JSON Schema subset validator, StreamRedactor, Event Catalogue"]
    Store["orch.store (caps: Clock, Fs, Stdio)<br/>bsqlite schema (named CHECKs), migrations, StorePort.Live,<br/>EventSink, ProjectionStore (single module), EffectOutbox,<br/>effect_runnable_heads, Receipts, HistoryPaging, Artifacts, Budgets"]
    Mcp["orch.mcp (caps: [])<br/>CoreToolId (9 tools), HostTools port (ToolCallContext/ToolOutcome),<br/>@derive(std.JsonSchema), Visibility bitmask, tool_search + binary guides,<br/>layered on upstream Blood pkg/mcp + pkg/jsonrpc"]
    Runtime["orch.runtime (caps: Clock, Fs, Random, Scheduler, Stdio)<br/>Orchestrator over StorePort, ThreadLocks + Lock Witnesses, 4-Lane EffectWorker,<br/>DelegateLaunchAdmission, ProviderMux, RunExecution, ProgressGuard,<br/>Recovery, Streaming + FleetAttention, DueHint (30s cap), ExtensionHost, PeerSupervisor"]
    ExtCore["orch.extensions (caps: Clock, Fs, Process, Random, Scheduler, Stdio)<br/>Git WorktreeIsolation & GitCheckpoint (pure std.sys.Process),<br/>HandoffPackV1 renderer, Reducer Workflows (WorkflowDef)"]
    ExtPack["First-Class I-16 Extension Packages (own bsqlite DB + EventsSince + idempotent commands)<br/>orch.schedule · orch.workgraph · orch.candidates · orch.panels · orch.teams · orch.landing · orch.remote · orch.telemetry"]
    Host["Host Adapter (e.g. apps/zondad/orch, adds Libc only for ConfinedFs / optional PTY)<br/>ProviderMux (ACP/Claude/Codex), pkg/snapshots + semantic rebase, pkg/skills,<br/>HostTools, ConfinedFs (DirFd), ExtensionMux (T0/T1-Lua/T2-stdio), Zonda Gate/Caller bridge"]

    Store --> Core
    Mcp --> Core
    Runtime --> Core
    Runtime --> Store
    Runtime --> Mcp
    ExtCore --> Core
    ExtCore --> Store
    ExtCore --> Runtime
    ExtPack --> Core
    ExtPack --> Runtime
    Host --> Runtime
    Host --> ExtCore
    Host --> ExtPack
```

**Strict DAG Rules & Verified Blood `0.0.25` Packaging Laws:**
1. **`orch.core` purity (R23 C5):** `orch.core` depends **only** on Blood `std` and declares `caps: []`. Because Blood's `caps: []` does not prevent exporting functions that accept caller-passed `needs` services (`blood guide packages`), CI enforces a hard lint check asserting **zero non-empty `needs` clauses** on every function in `orch.core` (and zero `walk` dependency — `orch.core` embeds its own pure zero-alloc `glob_match` rather than pulling `walk`'s `.Env`/`.Fs` caps).
2. **`orch.store` single SQL owner (`StorePort` seam for L2 VM testing, R24 P1):** `orch.store` owns 100% of `orch.db` SQL, migrations, transactions, `bsqlite.Database.returning_params`, and `Database.transaction_immediate`. It exposes a narrow **`shareable service StorePort`** with two implementations: `StorePort.Live` (backed by `bsqlite` RW writer + RO reader pool) and `StorePort.Model` (pure in-memory state machine inside `orch.core`/`orch.store` test support, enabling deterministic `blood test --engine vm --seeds` L2 swarm verification because `bsqlite` cannot run inside the VM). A mandatory `verify.compare` tape-equivalence test keeps `StorePort.Model` locked to `StorePort.Live`.
3. **`orch.mcp`:** Depends on `orch.core` plus vendored upstream Blood `0.0.25` `jsonrpc` (`caps: []`) and `mcp` (`caps: []`). Tool argument structs use `@derive(std.Json, std.JsonSchema)` so schemas never drift from decoders (R23 C7).
4. **`orch.runtime`:** Declares `[.Clock, .Fs, .Random, .Scheduler, .Stdio]` (zero `.Net`, zero `.Process`, zero `.Env`, zero `.Libc`), interacting with providers, isolation, checkpoints, extensions, remote peers, and host tools exclusively via `shareable service` ports (`ProviderAdapter`, `IsolationProvider`, `CheckpointProvider`, `ExtensionHost`, `RemoteHostPort`, `HostTools`).
5. **First-Class Extension Packages (I-16):** `orch.schedule`, `orch.workgraph`, `orch.candidates`, `orch.panels`, `orch.teams`, `orch.landing`, `orch.remote`, and `orch.telemetry` NEVER open or write `orch.db`. Each owns its own `bsqlite` file (when durable state is needed), consumes core's versioned event catalogue via `EventsSince(cursor)`, persists intent + deterministic `stable_command_id` locally before submitting idempotent core commands, and coordinates completion/timing via core's `thread_holds`, `due_timers`, and validated `EffectKind.Ext { name }`.
6. **`orch.extensions` Git CLI (zero `.Env`, zero C FFI):** Uses pure-Blood `std.sys.Process` Git CLI exclusively (zero `pkg/git`, zero `.Env`, zero `.Libc`). Because `std.sys.Command.env` replaces the child environment when set, the host injects `base_process_env: Vec<str>` at composition time (just like `SipKey`) so private `GIT_INDEX_FILE` and stripped `GIT_*` overrides work without `.Env`.
7. **Zero dependency on Zonda** in `orch.*`: `ConfinedFs` (`std.os.DirFd`, `caps: [.Fs, .Libc]`) and optional PTY/terminal plugins live strictly at the host adapter (`apps/zondad/orch`) or opt-in host plugin boundary.

### 2.2 Exact `package.blood` Manifests

All manifests follow Blood `0.0.25` workspace rules (`Workspace { members: ["./*", "./vendor/**"] }`; no symlinks; no `batches` in vendored manifests). `verify` (`vendor/blood/pkg/verify`) is vendored into `pkg/vendor/verify` as a `test_deps` entry for L1 model checking and `verify.compare`.

```blood
// pkg/orch_core/package.blood
/// Pure orchestration domain model, linear typestates, state machines, policy/budget/join/guard
/// kernels, JSON Schema subset validator, StreamRedactor, and Core Event Catalogue.
/// CI asserts empty `needs` on every function in this package.
Package {
    name: "orch.core"
    src: "."
    caps: []
    test_deps: [
        Dep { name: "verify" },
    ]
}
```

```blood
// pkg/orch_store/package.blood
/// Pure-Blood bsqlite persistence layer: named-CHECK schema, migrations, StorePort.Live,
/// EventSink, ProjectionStore (single module), EffectOutbox, Receipts, Artifacts, Budgets.
/// Caller injects `std.crypto.SipKey`, keeping `.Random` out of runtime store caps.
Package {
    name: "orch.store"
    src: "."
    deps: [
        Dep { name: "orch.core" },
        Dep { name: "bsqlite", caps: [.Clock, .Fs, .Stdio] },
    ]
    test_deps: [
        Dep { name: "verify" },
    ]
    caps: [.Clock, .Fs, .Stdio]
    test_caps: [.Clock, .Fs, .Random, .Stdio]
}
```

```blood
// pkg/orch_mcp/package.blood
/// Provider-agnostic MCP/tool registry, CoreToolId (9 tools) + HostTools port (ToolCallContext /
/// ToolOutcome), @derive(std.JsonSchema), visibility bitmasks, tool_search + binary guides,
/// and submit_output, layered atop vendored Blood 0.0.25 `mcp` and `jsonrpc`.
Package {
    name: "orch.mcp"
    src: "."
    deps: [
        Dep { name: "orch.core" },
        Dep { name: "jsonrpc" },
        Dep { name: "mcp" },
    ]
    caps: []
}
```

```blood
// pkg/orch_runtime/package.blood
/// Structured concurrency runtime: Orchestrator over StorePort, 4-lane EffectWorker,
/// ProviderMux, RunExecution, ProgressGuard, Recovery, Streaming + FleetAttention, DueHint,
/// ExtensionHost, and PeerSupervisor. Zero .Net, zero .Process, zero .Env, zero .Libc.
Package {
    name: "orch.runtime"
    src: "."
    deps: [
        Dep { name: "orch.core" },
        Dep { name: "orch.store", caps: [.Clock, .Fs, .Stdio] },
        Dep { name: "orch.mcp" },
        Dep { name: "schedule", caps: [.Clock] },
    ]
    test_deps: [
        Dep { name: "verify" },
    ]
    caps: [.Clock, .Fs, .Random, .Scheduler, .Stdio]
    test_caps: [.Clock, .Fs, .Random, .Scheduler, .Stdio]
}
```

```blood
// pkg/orch_extensions/package.blood
/// Core-bundled extensions: Git WorktreeIsolation (inspect-before-reclaim & ProvisionPlan),
/// GitCheckpoint (private GIT_INDEX_FILE & merge-tree preflight), HandoffPackV1, Reducer Workflows.
/// Pure-Blood `std.sys.Process` Git CLI only (zero `pkg/git`, zero `.Env`, zero C FFI).
Package {
    name: "orch.extensions"
    src: "."
    deps: [
        Dep { name: "orch.core" },
        Dep { name: "orch.store", caps: [.Clock, .Fs, .Stdio] },
        Dep { name: "orch.runtime", caps: [.Clock, .Fs, .Random, .Scheduler, .Stdio] },
        Dep { name: "schedule", caps: [.Clock] },
    ]
    caps: [.Clock, .Fs, .Process, .Random, .Scheduler, .Stdio]
    test_caps: [.Clock, .Fs, .Process, .Random, .Scheduler, .Stdio]
}
```

*(First-class I-16 extension packages — `orch.schedule`, `orch.workgraph`, `orch.candidates`, `orch.panels`, `orch.teams`, `orch.landing`, `orch.remote`, `orch.telemetry` — each follow the same manifest discipline: `orch.core` + `orch.runtime` + `bsqlite` for their own private DB, adding `.Process` only in `orch.landing` / `orch.schedule` prechecks and `.Net` only in host transports/exporters; see §8.6.)*

### 2.3 Effect-TS to Blood `0.0.25` Architecture Mapping (Compiler- & Runtime-Verified)

Every Effect-TS primitive maps cleanly to a verified Blood `0.0.25` construct (verified against Blood commit `427981f4` in R23 & R24):

| Pattern | Blood `0.0.25` Replacement | Verified Blood `0.0.25` Rule (R23 / R24) |
|---|---|---|
| Service interface | `pub shareable service Name { ... }` | **House rule:** mark every cross-`fork` service `shareable` (compiler enforces `shareable` on `par_map` and `shareable` layers; R23 C6). |
| Layer & authority attenuation | `pub layer Name.Live(...): Name` + forwarding `layer Tools.ReadOnly: Tools needs { Tools } { fn write(..) { .. } .. }` | Layers capture `view`/`move` only; trailing `..` forwards unchanged ops for `Plan`-mode attenuation (R23 §1.2). |
| Structured concurrency | Nested `scope { ... }` + plain `fork { ... }` into `Vec.new_linear()` inside `@inline OrchestratorRuntime.run(cfg) { rt => ... }` | **Never** use `for_n_*` / `par_*` for >64 agents (`PAR_MAX_RUNS = 64`); plain `fork` scales to carrier limit (~`max(256, 16*CPUs) - 2`, R24 §1.1). |
| Bounded channels | `std.sync.Channel.new(cap)` with explicit **`cap > 0`** | **`Channel.new(0)` is UNBOUNDED** (R24 §1.1); always pass explicit positive capacity. `try_send` returns linear item on `Full`/`Closed`. |
| One-shot vs repeatable wake | One-shot: `std.sync.WaitFlag`; Repeatable: cap-1 `std.sync.Channel<()>` | `WaitFlag` is a sticky one-shot (no reset; set beats cancel/timeout). Use cap-1 `Channel<()>` for lane/`DueHint` wakes. |
| In-flight cancellation | `race { EffectRace.Finished(execute()), { cancel_tok.wait(); EffectRace.Cancelled } }` | Linear `CancelSource` stored in `std.SlotMap<CancelSource>` + `SecureMap<EffectId, Key>`, shared via `CancelSource.share`. Never use `Semaphore.acquire` or `Latch.wait` for cancellable waits. |
| Linear typestates & proofs | `pub linear struct` with `priv` fields (sealed to home namespace) | Compiler enforces exact-once consumption (`linear_not_consumed`, `use_after_move`, `privacy_violation`). Complements — never replaces — durable crash recovery because traps/SIGKILL skip `defer` (R23 §2). |
| Secrets & untrusted text | `std.crypto.Secret<std.bytes.Bytes>` (linear, wiped), `std.Redacted<str>` (`eq_str`, no `Json`/`Eq`), `UntrustedText` (no `Show`) | `Secret<str>` has no `Wipe` — always wrap `Bytes`/`Vec<u8>`. `@derive(std.Json)` over `Redacted` or `linear` fails to compile (R23 §1.7). |
| Zero-alloc checks | `@budget(max_heap_allocs: 0)` **ONLY on private wrappers in `*_tests.blood`** | **`@budget` on a production `fn` is a runtime trap (exit 101) that skips `defer` and suppresses inlining** (R23 C4). Never annotate production functions! |
| Dynamic JSON & MCP schemas | Recursive `@std.Json(deny_unknown_fields)` + `@derive(std.JsonSchema)` + Draft 2020-12 runtime subset | `deny_unknown_fields` is non-recursive (R23 §1.6) — annotate every reachable wire struct and test each one. |
| Model checking & crash sweeps | `verify.Model` (`explore`, `liveness`, `compare`, `assert_all_break`) + native `std.sim.SimDisk` (`sim_fs_cut_sweep`) | `bsqlite` and `MemFs` cannot run in `--engine vm` (R24 P1); use 4-layer L1–L4 verification (§10.1). |

### 2.4 Linear Resource, Typestate & Cross-Package Sealing Laws (`N-01`, `N-02`, `F-01`, `F-02`, `F-10`)

**Cross-Package Linear Token Law (Blood `0.0.25` Compiler-Verified, `N-02`):**
In Blood `0.0.25`, both constructing and destructuring a `pub linear struct` or `pub linear enum` are **sealed to its own package AND namespace** (reopening the namespace in another package is rejected with `privacy_violation`). Furthermore, exposing `pub` fields on a linear struct allows foreign packages to mutate/retarget those fields. Therefore, every linear typestate token in `orch.*` obeys four strict rules:
1. All fields on every linear token are **`priv`** (preventing foreign field mutation/retargeting).
2. Each token is defined in the **exact package and namespace of the component that mints it** (never minted by external service implementations such as `ProviderAdapter` or `IsolationProvider`).
3. Each token exposes `pub` consuming functions in its home namespace (`redeem` returning its plain data facts, or a consuming transition to the next typestate) so consumers in downstream packages can discharge the token cleanly.
4. No function maps a post-dispatch or terminal token back to an earlier pre-barrier state.

The following types are `linear` (or wrap linear handles) and obey strict single-owner exact-once consumption:
1. **`ClaimedRun` → `BarrierReceipt` → `DispatchedRun` | `RefusedRun`** (package `orch.store`, `namespace orch.store`, `F-01`): `ClaimedRun` is a flow token created after `AllocateAttempt` via `ClaimedRun.for_attempt(entry, attempt_id)`. Only `StoreWriter.RecordPromptDispatched` consumes `ClaimedRun` and mints `BarrierReceipt` post-COMMIT (verified by Clause 1 precondition `run.status == Starting && run.queue_held == 0 && active_attempt_id == attempt_id && prompt_dispatched_at IS NULL`, guaranteeing at most one `BarrierReceipt` ever minted per `attempt_id`). `ProviderAdapter.start_turn` takes `move barrier: BarrierReceipt` and infallibly returns `StartTurnOutcome` (`Started { dispatched } | NotSent { refused, retryable, code, message } | OutcomeUnknown { dispatched, code, message }`), using `BarrierReceipt.into_dispatched` / `BarrierReceipt.into_refused`. `DispatchedRun` has only terminal consuming exits (`finalize_run`, `hold_unknown_outcome`) and **no retry path**.
2. **`NoLocks` → `ThreadHeld` → `DescendantHeld`** (`orch.runtime`, `N-01`, §5.2): Root-level thread lock acquisition consumes `move n: NoLocks` (`lock_thread` → `ThreadHeld`, `unlock_thread` → `NoLocks`). Code holding only a `ThreadHeld` has no `NoLocks` token to start a root acquisition (compile-time `use_after_move`/missing-token check); legal ancestor→descendant double-locking uses `lock_descendant(h, child_id, child_depth) -> DescendantHeld` with runtime rank check (`LockRankViolation`, `BLOOD_RT_LOCKDEP=1`).
3. **`HumanAuthority`** (package `orch.core`, `namespace orch.core`, `F-02`): `pub linear struct HumanAuthority { priv ceiling: RuntimeMode, priv device_id: Option<DeviceId> }`, backed by a three-layer enforcement model: (a) type-sealed linear token (cannot be built, copied, or reused outside `orch.core` — compile time), (b) CI source allow-list restricting calls to `HumanAuthority.from_auth` and `AuthContext.for_human` strictly to authenticated human RPC boundary files (§10.4), and (c) runtime re-validation in `StoreWriter` via `HumanAuthority.redeem` matching `caller.device_id` on `WriteReq.CommitCommand.human_auth`. Required for the canonical human-only command set (§9.1): `AnswerRuntimeRequest`, `AnswerRequestBatch`, `AdjustBudgetScope`, `SetAutomationPaused`, `RedriveEffect`, `DismissEffect`, `PromoteArtifact`, `ApproveReviewGate`, `WaiveReviewGate`, and `ResolveDecisionGate(human_only = true)`.
4. **`StepPermit` (`orch.store`) & `ExitProof` (`orch.runtime`)** (`F-04`, `F-10`): `StepPermit` (sealed in `orch.store`) is minted by `StoreWriter.MintObligationPermit` post-COMMIT of an `obligations` intent row and consumed by `IsolationProvider.prepare` via `StepPermit.redeem`; the durable `held`/`undone`/`stuck` transition is recorded by `SettleEffect` keyed by `obligation_id`. `ExitProof` (sealed in `orch.runtime`) is minted by `orch.runtime`'s cleanup worker **only** when `IsolationProvider.inspect` verifies the workspace is clean (`dirty_tracked == 0 && untracked_files == 0 && unpushed_commits == 0`), OR when a human explicitly confirms `discard_uncommitted == true` matching `expected_risk_digest == inspect.risk_digest`, and is consumed by `IsolationProvider.remove` via `ExitProof.redeem`. Dirty/unpushed workspaces are never auto-committed to Git and never deleted without human confirmation.
5. **`std.crypto.Secret<std.bytes.Bytes>`** (`orch.runtime`, R23 P3): Stored inside `std.SlotMap<SecretEntry>` inside `SecretVault`, taken once for `ProviderAdapter.respond_secret_request`, and wiped via `Secret.wipe` on take or teardown (`Shared.release_mutex_with`).
6. **OS & Concurrency Handles:** `bsqlite.Database`, `bsqlite.Statement`, `std.tasks.Task<T, E>`, `std.sync.Channel<T>` / `Sink<T>`, `std.tasks.CancelSource`, `zonda.acp.AcpSession` (owned by Scope 2 `SessionSupervisor`), and host-boundary `ConfinedFs` (`DirFd`).

---

## 3. Domain Model, IDs & State Machines

### 3.1 Strongly Typed IDs, `std.FieldPatch<T>` & Open vs Closed Enums

All identifiers are validated non-empty UTF-8 newtypes (`<= 128` bytes, ASCII printable `0x21..=0x7E`, no control chars or NUL). All persisted timestamps are **epoch milliseconds (`i64`)** bound as SQL parameters—never SQL `'now'` or `julianday(ISO)` strings (avoiding `bsqlite`'s stopped SQL clock and locale/ISO parsing overhead). Monotonic durations and retry deadlines use `u64` nanoseconds (`MonoNs`).

**Validated Transparent IDs & `std.SipHash` Law:**
Every ID struct keeps its `raw: str` field **`priv`** so external callers cannot bypass validation. Each ID type exposes `Id.parse(s: str) -> Id fails { InvalidId }` and `Id.as_str(id: Id) -> str`, implements `std.Json` as a **transparent JSON string** (encoding directly as `"thr_..."` rather than `{"raw":"..."}`, and decoding through `Id.parse` so malformed wire IDs fail closed), and implements `std.SipHash` by delegating to `std.SipHash.sip_hash(id.raw, key)` so every ID type is a valid key in `std.SecureMap<Id, V>`:

```blood
namespace orch.core

@derive(Eq, Show)
pub struct InvalidId { pub kind: str, pub reason: str }

pub fn validate_id_bytes(kind: str, s: str) -> str fails { InvalidId } {
    let bytes = std.bytes.of_str(s)
    if bytes.len() == 0u64 || bytes.len() > 128u64 {
        fail InvalidId { kind: kind.clone(), reason: "length must be 1..=128 bytes" }
    }
    for b in bytes {
        if b < 0x21u8 || b > 0x7Eu8 {
            fail InvalidId { kind: kind.clone(), reason: "must contain printable ASCII without whitespace or NUL" }
        }
    }
    s.clone()
}

// Canonical validated ID pattern (repeated across all 31 ID newtypes below):
@derive(Eq, Hash, Ord, Show)
pub struct ThreadId { priv raw: str }

pub fn ThreadId.parse(s: str) -> ThreadId fails { InvalidId } {
    ThreadId { raw: validate_id_bytes("ThreadId", s)? }
}
pub fn ThreadId.as_str(id: ThreadId) -> str { id.raw.clone() }

impl std.SipHash for ThreadId {
    fn sip_hash(x: ThreadId, key: std.crypto.SipKey) -> u64 {
        std.SipHash.sip_hash(x.raw, key)
    }
}
impl std.Json for ThreadId {
    // Transparent JSON string encode + validating decode via ThreadId.parse (rejects non-strings & invalid IDs).
    ...
}

// Identical priv-field + parse + as_str + transparent std.Json + std.SipHash newtypes:
pub struct ProjectId          { priv raw: str }
pub struct RunId              { priv raw: str }
pub struct AttemptId          { priv raw: str }
pub struct ProviderTurnId     { priv raw: str }
pub struct TurnItemId         { priv raw: str }
pub struct MessageId          { priv raw: str }
pub struct TaskId             { priv raw: str }
pub struct RequestId          { priv raw: str }
pub struct CommandId          { priv raw: str }
pub struct EventId            { priv raw: str }
pub struct EffectId           { priv raw: str }
pub struct ProviderInstanceId { priv raw: str }
pub struct ProviderThreadId   { priv raw: str }
pub struct SessionHandleId    { priv raw: str }
pub struct TransferId         { priv raw: str } // replaces HandoffId across unified context_transfers
pub struct SpawnGroupId       { priv raw: str }
pub struct CheckpointId       { priv raw: str }
pub struct SecretHandleId     { priv raw: str }
pub struct ArtifactId         { priv raw: str }
pub struct BudgetScopeId      { priv raw: str }
pub struct AttentionId        { priv raw: str }
pub struct WaitId             { priv raw: str }
pub struct ObligationId       { priv raw: str }
pub struct GateId             { priv raw: str }
pub struct EnvironmentId      { priv raw: str }
pub struct LinkId             { priv raw: str }
pub struct DeviceId           { priv raw: str }
pub struct CompactionId       { priv raw: str }
pub struct WorkspaceId        { priv raw: str }
pub struct RoleId             { priv raw: str }

/// Non-printable wrapper for untrusted external/agent text (`r23` P3).
/// Deliberately omits `Show` so `"System: $untrusted"` fails to compile; must pass through
/// explicit length-delimited fencing before entering any prompt.
@derive(Eq)
pub struct UntrustedText { priv text: str }
pub fn UntrustedText.new(text: str) -> UntrustedText { UntrustedText { text } }
pub fn UntrustedText.frame_as_data(u: UntrustedText, origin: str) -> str { ... }

@derive(Copy, Eq, Hash, Ord, Show, std.Json)
@std.Json(transparent)
pub struct EpochMs { pub ms: i64 }

@derive(Copy, Eq, Hash, Ord, Show)
pub struct MonoNs { pub ns: u64 }

@derive(Copy, Eq, Hash, Ord, Show, std.Json)
@std.Json(transparent)
pub struct Sequence { pub seq: i64 }

/// Per-process resume cursor (`r21` G1/G2): detects backup rollback across restarts.
@derive(Eq, Hash, Show, std.Json)
@std.Json(deny_unknown_fields)
pub struct StreamCursor {
    pub log_run_id: str,
    pub sequence: Sequence,
}

@derive(Eq, Show)
pub struct LogRun {
    pub ordinal: i64,
    pub log_run_id: str,
    pub started_after: Sequence,
}
```

#### Explicit Absent vs Null Presence (`std.FieldPatch<T>`)

Patch commands, thread-shell diffs, and partial updates distinguish **"field omitted (leave existing value unchanged)"** from **"field explicitly set to `null` (clear existing value)"** using Blood `0.0.25`'s built-in `std.FieldPatch<T>` (`std/patch/field_patch.blood`, `std/json/patch.blood`):

- Variants: `std.FieldPatch.Unchanged | std.FieldPatch.Clear | std.FieldPatch.Set { value: T }`.
- In-place application: `patch.apply(mut target_option)` (`FieldPatch.apply(move p, mut target)`).
- JSON decoding: inside `@derive(std.Json)` structs, default the field to `= .Unchanged`: omitted key decodes to `.Unchanged`, explicit `null` decodes to `.Clear`, explicit value decodes to `.Set { value }`. Outbound patch serialization uses `Writer.field_patch` so `.Unchanged` keys are omitted.

#### Open (Forward-Compatible) vs Closed Persisted Enums

Persisted events, projection payloads, and third-party provider wire frames must tolerate newer schema versions during rollbacks or mixed-version upgrades (`EventSink.ts:342-353`). Only **closed** state-machine enums carry SQL `CHECK (...)` constraints; **open** extensible enums omit SQL `CHECK` constraints and implement a shared `"known or Unknown(raw)"` `std.Json` codec (never constructed by writers, preserved losslessly on read-modify-write, rejected by strict wire command decoders):

| Category | Enums / Columns | SQL `CHECK (...)`? | Blood `std.Json` Strategy |
|---|---|---|---|
| **Closed State-Machine Enums** | `ThreadKind`, `ThreadStatus`, `RunStatus`, `AttemptStatus`, `QueueLane`, `DelegationMode`, `CompletionWake`, `DelegatedTaskStatus`, `CompletionDeliveryState`, `RuntimeRequestKind`, `RuntimeRequestStatus`, `RuntimeRequestResponseMode`, `AnswerDeliveryState`, `EffectLane`, `EffectStatus`, `AdmissionClass`, `NativeRefStrength`, `NativeChildState`, `WorkState`, `ReceiptStatus`, `RuntimeMode`, `InteractionMode`, `AttentionState`, `BlockReason`, `WaitKind`, `WaitState`, `JoinKind`, `JoinStatus`, `HoldClass`, `BudgetState`, `ObligationState`, `TransferKind`, `TransferStatus`, `CompactionTier`, `CompactionState`, `ResourceLiveness`, `RemoteLaunchState`, `Provenance`, `CheckVerdict`, `DecisionGateStatus`, `ReviewGateState` | **YES — ALWAYS explicitly named (`CONSTRAINT ck_<table>_<col> CHECK (...)`)** so future enum widening uses two `ALTER TABLE`s without table rebuilds (R25 verified) | `@derive(std.Json)` |
| **Open / Extensible Enums** | `DriverKind`, `TurnItemKind`, `TurnItemStatus`, `EffectKind` (in DB), `IsolationKind`, `CheckpointProviderKind`, `event_type`, `attention_items.source_kind`, `due_timers.owner_kind`, `obligations.kind`, `artifacts.kind`, `effect_outbox.failure_class` | **NO** (unconstrained `TEXT`) | Explicit `std.Json` impl mapping known tags and falling back to `Unknown(...)` on persisted reads; strict wire decoders reject `Unknown` |

```blood
/// Open enum with explicit `std.Json` impl (encode known wire slug or raw string;
/// decode unknown strings to `DriverKind.Unknown(raw)` on persisted reads).
@derive(Eq, Show)
pub enum DriverKind {
    Acp,
    ClaudeCode,
    Codex,
    ReplayFake,
    /// Decode-only forward compatibility for persisted rows written by a newer binary.
    Unknown(str),
}
impl std.Json for DriverKind { ... }

/// Open item kind with explicit `std.Json` impl (encodes/decodes snake_case tag;
/// unknown kinds preserve raw tag + JSON payload).
@derive(Eq, Show)
pub enum TurnItemKind {
    UserMessage,
    AssistantMessage,
    Reasoning,
    ToolCall,
    ToolResult,
    InterruptRequest,
    InterruptResult,
    SteerRequest,
    SteerApplied,
    SteerDeclined,
    HandoffNotice,
    CompactionBoundary,
    StopReason,
    FailureNotice,
    CheckpointMarker,
    Unknown { raw_kind: str, raw_json: str },
}
impl std.Json for TurnItemKind { ... }
```

### 3.2 Core Aggregate Structs & Enums

#### Execution Modes & Ceilings

```blood
/// Ordered privilege levels: numeric rank strictly increases with authority.
@derive(Copy, Eq, Hash, Ord, Show, std.Json)
@std.Json(rename_all: "kebab-case")
pub enum RuntimeMode {
    ApprovalRequired,   // rank 0 (most restrictive)
    AutoAcceptEdits,    // rank 1
    Auto,               // rank 2
    FullAccess,         // rank 3 (least restrictive)
}

pub fn runtime_mode_rank(m: RuntimeMode) -> u8 {
    match m {
        RuntimeMode.ApprovalRequired => 0u8,
        RuntimeMode.AutoAcceptEdits => 1u8,
        RuntimeMode.Auto => 2u8,
        RuntimeMode.FullAccess => 3u8,
    }
}

/// Strictly narrowing check: child/requested mode must not exceed ceiling.
pub fn mode_within_ceiling(requested: RuntimeMode, ceiling: RuntimeMode) -> bool {
    runtime_mode_rank(requested) <= runtime_mode_rank(ceiling)
}

@derive(Copy, Eq, Hash, Ord, Show, std.Json)
@std.Json(rename_all: "kebab-case")
pub enum InteractionMode {
    Plan,     // rank 0 (read-only planning)
    Default,  // rank 1 (normal execution)
}

pub fn interaction_mode_rank(m: InteractionMode) -> u8 {
    match m {
        InteractionMode.Plan => 0u8,
        InteractionMode.Default => 1u8,
    }
}

@derive(Copy, Eq, Show, std.Json)
@std.Json(deny_unknown_fields)
pub struct ExecutionModes {
    pub runtime_mode: RuntimeMode,
    pub interaction_mode: InteractionMode,
}

/// Server-verified caller identity constructed strictly from session/transport auth
/// (NEVER decoded from wire command JSON).
@derive(Eq, Show)
pub enum Principal {
    Human,
    Agent {
        thread_id: ThreadId,
        run_id: RunId,
        root_thread_id: ThreadId,
    },
    System,
    /// Authenticated remote peer daemon (`r21` P4): can launch/observe/stop its own work
    /// and answer `UserQuestion` on it; NEVER answers `Approval` or `SecretRequest`.
    Peer {
        environment_id: EnvironmentId,
        link_id: LinkId,
    },
    /// Authenticated local extension (`r04` P4): strictly narrow command set + causation depth cap.
    Extension {
        extension_id: str,
    },
}

/// Device / companion scopes (`r21` §2.8, `r02` P7).
pub const SCOPE_VIEW: u32            = 1u32 << 0
pub const SCOPE_RESPOND: u32         = 1u32 << 1
pub const SCOPE_STEER: u32           = 1u32 << 2
pub const SCOPE_MANAGE: u32          = 1u32 << 3
pub const SCOPE_DESKTOP_CONTROL: u32 = 1u32 << 4  // never inherited by children

@derive(Eq, Show)
pub struct LinkOrigin {
    pub environment_id: EnvironmentId,
    pub link_id: LinkId,
}

/// Sealed server-verified authentication context (`F-02`, `F-17`).
/// All fields are `priv` (preventing foreign struct-literal construction or struct-update);
/// callers construct via per-principal constructors, with `for_human` and `HumanAuthority.from_auth`
/// restricted to human RPC boundary files by a CI call-site allow-list (§10.4).
@derive(Eq, Show)
pub struct AuthContext {
    priv principal: Principal,
    priv runtime_mode_ceiling: RuntimeMode,
    priv interaction_mode_ceiling: InteractionMode,
    priv capability_ceiling: CapabilityProfile,
    priv allowed_project_id: Option<ProjectId>,
    priv device_id: Option<DeviceId>,
    priv scopes: u32,
    /// Present when work arrived over a peer link: enforces one-hop federation (I-13).
    priv link_origin: Option<LinkOrigin>,
    /// Causation depth for extension-initiated commands (refused > 3; I-16).
    priv causation_depth: u32,
}

// Per-principal sealed constructors (`AuthContext.for_human` is CI-allow-listed to human RPC boundaries):
pub fn AuthContext.for_human(
    runtime_mode_ceiling: RuntimeMode,
    interaction_mode_ceiling: InteractionMode,
    capability_ceiling: CapabilityProfile,
    allowed_project_id: Option<ProjectId>,
    device_id: Option<DeviceId>,
    scopes: u32,
) -> AuthContext { ... }
pub fn AuthContext.for_agent(
    thread_id: ThreadId,
    run_id: RunId,
    root_thread_id: ThreadId,
    runtime_mode_ceiling: RuntimeMode,
    interaction_mode_ceiling: InteractionMode,
    capability_ceiling: CapabilityProfile,
    allowed_project_id: ProjectId,
    scopes: u32,
) -> AuthContext { ... }
pub fn AuthContext.for_system(capability_ceiling: CapabilityProfile) -> AuthContext { ... }
pub fn AuthContext.for_peer(
    environment_id: EnvironmentId,
    link_id: LinkId,
    runtime_mode_ceiling: RuntimeMode,
    interaction_mode_ceiling: InteractionMode,
    capability_ceiling: CapabilityProfile,
    scopes: u32,
) -> AuthContext { ... }
pub fn AuthContext.for_extension(
    extension_id: str,
    runtime_mode_ceiling: RuntimeMode,
    interaction_mode_ceiling: InteractionMode,
    capability_ceiling: CapabilityProfile,
    causation_depth: u32,
) -> AuthContext { ... }

// Owning / read accessors (required for cross-package readers and `lower_agent_command`, N-04):
pub fn AuthContext.principal(c: AuthContext) -> Principal { c.principal.clone() }
pub fn AuthContext.runtime_mode_ceiling(c: AuthContext) -> RuntimeMode { c.runtime_mode_ceiling }
pub fn AuthContext.interaction_mode_ceiling(c: AuthContext) -> InteractionMode { c.interaction_mode_ceiling }
pub fn AuthContext.capability_ceiling(c: AuthContext) -> CapabilityProfile { c.capability_ceiling.clone() }
pub fn AuthContext.allowed_project_id(c: AuthContext) -> Option<ProjectId> { c.allowed_project_id.clone() }
pub fn AuthContext.device_id(c: AuthContext) -> Option<DeviceId> { c.device_id.clone() }
pub fn AuthContext.scopes(c: AuthContext) -> u32 { c.scopes }
pub fn AuthContext.link_origin(c: AuthContext) -> Option<LinkOrigin> { c.link_origin.clone() }
pub fn AuthContext.causation_depth(c: AuthContext) -> u32 { c.causation_depth }

/// Single-use linear token proving `Principal.Human` authority (`r20` P3, `r23` P4, `F-02`).
/// Three-layer defense:
///   1. Compile-time sealed linear token (cannot be built, copied, mutated, or reused outside `orch.core`),
///   2. CI call-site allow-list restricting `HumanAuthority.from_auth` and `AuthContext.for_human` to
///      authenticated human UI/CLI/device RPC boundary files (§10.4),
///   3. Runtime re-validation in `StoreWriter` via `HumanAuthority.redeem` matching `caller.device_id`.
/// Required on `WriteReq.CommitCommand.human_auth` for the canonical human-only command set (§9.1).
pub linear struct HumanAuthority {
    priv ceiling: RuntimeMode,
    priv device_id: Option<DeviceId>,
}

@derive(Eq, Show)
pub struct RedeemedHumanAuthority {
    pub ceiling: RuntimeMode,
    pub device_id: Option<DeviceId>,
}

@derive(Copy, Eq, Show)
pub enum AuthorityError {
    NotHuman,
    CeilingExceeded,
    MissingScope,
}

pub fn HumanAuthority.from_auth(
    caller: AuthContext,
    required_mode: RuntimeMode,
    required_scope: u32,
) -> HumanAuthority fails { AuthorityError } {
    match caller.principal {
        Principal.Human => {},
        _ => fail AuthorityError.NotHuman,
    }
    if runtime_mode_rank(required_mode) > runtime_mode_rank(caller.runtime_mode_ceiling) {
        fail AuthorityError.CeilingExceeded
    }
    if (caller.scopes & required_scope) != required_scope {
        fail AuthorityError.MissingScope
    }
    HumanAuthority { ceiling: caller.runtime_mode_ceiling, device_id: caller.device_id.clone() }
}

/// Consuming home-namespace discharge used by `StoreWriter` (`N-02`, `F-02`).
pub fn HumanAuthority.redeem(move auth: HumanAuthority) -> RedeemedHumanAuthority {
    let HumanAuthority { ceiling, device_id } = move auth
    RedeemedHumanAuthority { ceiling, device_id }
}

/// Layered capability profile: every layer must agree so child/role/skill layers can ONLY narrow (`r14` P2).
pub const TOOL_READ: u32    = 1u32 << 0
pub const TOOL_WRITE: u32   = 1u32 << 1
pub const TOOL_COMMAND: u32 = 1u32 << 2
pub const TOOL_NETWORK: u32 = 1u32 << 3
pub const TOOL_SPAWN: u32   = 1u32 << 4

@derive(Eq, Show, std.Json)
@std.Json(deny_unknown_fields)
pub struct CapabilityLayer {
    pub name: str,
    pub tools: u32,
    /// Project-relative glob allowlist; `None` expresses no path opinion.
    /// `TOOL_COMMAND` is disallowed when `write_globs` is `Some` unless OS-sandboxed.
    pub write_globs: Option<Vec<str>>,
}

@derive(Eq, Show, std.Json)
@std.Json(deny_unknown_fields)
pub struct CapabilityProfile {
    pub layers: Vec<CapabilityLayer>,
}

@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum ContextPolicy {
    Brief,
    ForkParent,
    Clean,
}

/// Structured role specification (replaces bare `role: str`; unifies Zonda `WorkerRole`, `r14` P3).
@derive(Eq, Show, std.Json)
@std.Json(deny_unknown_fields)
pub struct RoleSpec {
    pub id: RoleId,
    pub when_to_use: str,
    pub layer: CapabilityLayer,
    pub context: ContextPolicy,
    pub default_model: Option<ModelSelection>,
    pub may_spawn: Vec<RoleId>,
}

/// Human-curated launch profile advertised in `orchestrator_capabilities` and resolved server-side (`r04` P7).
@derive(Eq, Show, std.Json)
@std.Json(deny_unknown_fields)
pub struct DelegateProfile {
    pub name: str,
    pub when_to_use: str,
    pub role_id: RoleId,
    pub model_selection: ModelSelection,
    pub execution_modes: ExecutionModes,
    pub instructions: Option<str>,
}

/// Multi-host placement & child reference (`r21` P2, `r02` P5, I-13).
@derive(Eq, Show, std.Json)
@std.Json(tag: "kind", rename_all: "snake_case", deny_unknown_fields)
pub enum ExecutionPlacement {
    Local,
    Peer { environment_id: EnvironmentId },
}

@derive(Eq, Show, std.Json)
@std.Json(tag: "kind", rename_all: "snake_case", deny_unknown_fields)
pub enum ChildRef {
    Local { thread_id: ThreadId, run_id: Option<RunId> },
    Remote { environment_id: EnvironmentId },
}

/// Three-valued liveness separating process observation from task outcome (`r01` P3, `r02` P2).
@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum ResourceLiveness {
    Live,
    Exited,
    Unverifiable,
}

/// Closed core isolation kinds plus validated host-registered extension kind.
@derive(Eq, Show, std.Json)
@std.Json(tag: "kind", rename_all: "snake_case", deny_unknown_fields)
pub enum IsolationKind {
    Shared,
    GitWorktree,
    Host { name: str },
}

/// Closed core checkpoint provider kinds plus validated host-registered extension kind.
@derive(Eq, Show, std.Json)
@std.Json(tag: "kind", rename_all: "snake_case", deny_unknown_fields)
pub enum CheckpointProviderKind {
    Noop,
    GitRef,
    Host { name: str },
}
```

#### `Thread` Projection & Lifecycle

```blood
@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum ThreadStatus {
    Active,
    Settled,
    Archived,
    Deleting,
    Deleted,
}

@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum ThreadKind {
    Root,
    Subagent,
    Forked,
}

@derive(Eq, Show, std.Json)
@std.Json(deny_unknown_fields)
pub struct ModelSelection {
    pub provider_instance_id: ProviderInstanceId,
    pub driver_kind: DriverKind,
    pub model: str,
    /// Provider-opaque options (reasoning effort, thinking budget, etc.).
    pub options_json: str,
}

@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum WorkState {
    Idle,
    Working,
    WaitingForChildren,
    ResultAvailable,
}

@derive(Eq, Show, std.Json)
pub struct ThreadProjection {
    pub id: ThreadId,
    pub project_id: ProjectId,
    pub kind: ThreadKind,
    pub status: ThreadStatus,
    pub title: Option<str>,
    pub parent_thread_id: Option<ThreadId>,
    pub parent_run_id: Option<RunId>,
    pub root_thread_id: ThreadId,
    pub delegation_depth: u32,
    pub model_selection: ModelSelection,
    pub execution_modes: ExecutionModes,
    pub runtime_mode_ceiling: Option<RuntimeMode>,
    pub interaction_mode_ceiling: Option<InteractionMode>,
    pub workspace_root: str,
    pub isolation_ref: Option<str>,
    pub active_run_id: Option<RunId>,
    pub active_provider_thread_id: Option<ProviderThreadId>,
    pub continuation_key: Option<str>,
    pub native_ref_strength: NativeRefStrength,
    /// Durable stop mark propagated atomically to descendants during cascade cancel.
    /// Cleared ONLY by `Principal.Human` (`SubmitMessage`/`ReleaseHeldRun`) or authorized
    /// parent follow-up (`DelegateTask { reuse_child_thread_id }`) when no ancestor stop is active (DEF-08).
    pub stop_requested: bool,
    /// Per-thread monotonic stop counter incremented on stop cascade AND on accepted human/parent resume.
    pub stop_epoch: i64,
    /// Global monotonic event sequence of the latest stop cascade covering this thread (DEF-07).
    pub stop_seq: i64,
    /// Armed usage-limit resume timestamp (replaces keeping a parked run `Running`).
    pub usage_limit_resume_at: Option<EpochMs>,
    pub usage_limit_source_run_id: Option<RunId>,
    pub usage_limit_chain_count: u32,
    pub latest_turn_ordinal: i64,
    pub compacted_through_run_id: Option<RunId>,
    /// Shared cross-device watermark: highest settled event sequence viewed by a human (`r05` P1, `r10` P2).
    pub seen_sequence: Sequence,
    /// Home environment owning this thread's authoritative DB (`r21` I-13).
    pub origin_host_id: EnvironmentId,
    /// Thread-level queue pause flag set by `Command.HoldQueue { held }` (`F-13`, `F-18`).
    pub queue_paused: bool,
    pub progress_revision: i64,
    pub progress_phase: Option<ProgressPhase>,
    pub progress_text: Option<str>,
    pub work_state: WorkState,
    pub last_sequence: Sequence,
    pub created_at: EpochMs,
    pub updated_at: EpochMs,
    pub deleted_at: Option<EpochMs>,
}

@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum NativeRefStrength {
    None,
    Weak,
    Strong,
}
```

#### `Run`, `ProviderTurnAttempt`, and `TurnItem`

```blood
@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum RunStatus {
    Queued,
    Starting,
    Running,
    Completed,
    Interrupted,
    Failed,
    Cancelled,
}

pub fn run_status_is_terminal(s: RunStatus) -> bool {
    match s {
        RunStatus.Completed | RunStatus.Interrupted | RunStatus.Failed | RunStatus.Cancelled => true,
        RunStatus.Queued | RunStatus.Starting | RunStatus.Running => false,
    }
}

@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum QueueLane {
    Completion,
    Notification,
    Message,
}

/// Explains WHY a queued run has `queue_held = true` (`r20` G8).
@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum HoldReason {
    OutcomeUnknown,
    CrashReview,
    UserEditing,
    UserPaused,
    PriorFailure,
    InvalidSelection,
}

@derive(Eq, Show, std.Json)
pub struct RunProjection {
    pub id: RunId,
    pub thread_id: ThreadId,
    pub ordinal: i64,
    pub status: RunStatus,
    pub queue_lane: QueueLane,
    pub queue_position: i64,
    /// When true, the queued run is held and skipped by auto-drain; `hold_reason` explains why.
    pub queue_held: bool,
    pub hold_reason: Option<HoldReason>,
    /// True when authored directly by the human user.
    pub user_authored: bool,
    /// Links this run to a delegated task (enables follow-up tasks on a finished child thread).
    pub delegated_task_id: Option<TaskId>,
    /// Links a usage-limit auto-resume run to the run that hit the usage limit.
    pub usage_limit_continuation_of_run_id: Option<RunId>,
    /// Modes and model captured at enqueue (`r20` §3.4); re-checked against live ceiling on drain.
    pub requested_modes: Option<ExecutionModes>,
    pub requested_model: Option<ModelSelection>,
    /// Immutable layered `CapabilityProfile` snapshot frozen at run launch (`r14` P2).
    pub capability_json: Option<str>,
    /// Temporary 2-minute lease while a human edits a queued message (`BeginQueuedRunEdit`).
    pub edit_lease_until: Option<EpochMs>,
    /// Set when `RollbackThread` logically rewinds past this run; forks still see it (`r22` G7).
    pub rolled_back_at: Option<EpochMs>,
    pub requested_at: EpochMs,
    pub started_at: Option<EpochMs>,
    pub ended_at: Option<EpochMs>,
    pub active_attempt_id: Option<AttemptId>,
    pub started_modes: Option<ExecutionModes>,
    pub interrupt_requested: bool,
    pub interrupt_request_item_id: Option<TurnItemId>,
    pub process_loss_count: u32,
    pub restart_resend_count: u32,
    /// Set to `true` on clean shutdown for never-dispatched user runs so recovery may
    /// auto-resend once without holding; cleared to `false` when claimed by recovery.
    pub has_unclaimed_shutdown_resend: bool,
    /// Snapshot of `threads.stop_epoch` AND global monotonic `event.sequence` when accepted (DEF-07).
    pub created_at_stop_epoch: i64,
    pub created_at_stop_seq: i64,
    pub awaiting_checkpoint_capture: bool,
    pub output_schema_json: Option<str>,
    pub submitted_output_json: Option<str>,
    pub completion_cohort: Option<DelegatedCompletionCohort>,
    pub stop_reason: Option<str>,
    pub failure_code: Option<str>,
    pub failure_message: Option<str>,
    pub last_sequence: Sequence,
}

@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum AttemptStatus {
    Starting,
    Running,
    Completed,
    Interrupted,
    Failed,
    Abandoned,
    /// Provider explicitly refused BEFORE executing the prompt (`RefusedBeforePrompt`; N-05).
    /// Excluded from §8.1 earlier-attempt dispatch predicates so retryable refusals can safely rewind.
    Refused,
}

@derive(Eq, Show, std.Json)
pub struct ProviderTurnAttempt {
    pub id: AttemptId,
    pub run_id: RunId,
    pub thread_id: ThreadId,
    pub attempt_ordinal: i64,
    pub provider_thread_id: ProviderThreadId,
    /// Recorded per attempt so cost/audit survive later thread model switches (R25 C4, DEF-21).
    pub provider_instance_id: ProviderInstanceId,
    pub model: str,
    pub provider_turn_id: Option<ProviderTurnId>,
    pub native_turn_ref: Option<str>,
    pub status: AttemptStatus,
    pub liveness: ResourceLiveness,
    /// Committed durably (`synchronous = FULL`) BEFORE prompt bytes are written to provider.
    pub prompt_dispatched_at: Option<EpochMs>,
    /// True only once provider acknowledges prompt receipt (`PromptAccepted` / first turn update).
    pub prompt_accepted: bool,
    pub started_at: EpochMs,
    pub ended_at: Option<EpochMs>,
    /// Cumulative provider usage counters + already-charged watermarks for idempotent delta billing (R19 Gap C).
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub cached_input_tokens: Option<i64>,
    pub cache_write_tokens: Option<i64>,
    pub reasoning_tokens: Option<i64>,
    pub context_window_tokens: Option<i64>,
    pub context_used_tokens: Option<i64>,
    pub charged_tokens: i64,
    pub charged_microusd: i64,
}

/// Open persisted enum (`§3.1`): omits SQL `CHECK` and implements explicit `std.Json`
/// mapping known snake_case tags and falling back to `Unknown(raw)` on persisted reads.
@derive(Eq, Show)
pub enum TurnItemStatus {
    Streaming,
    Pending,
    Running,
    Completed,
    Interrupted,
    Failed,
    Declined,
    Withdrawn,
    /// Decode-only forward compatibility for persisted rows written by a newer binary.
    Unknown(str),
}
impl std.Json for TurnItemStatus { ... }

@derive(Eq, Show, std.Json)
pub struct TurnItem {
    pub id: TurnItemId,
    pub thread_id: ThreadId,
    pub run_id: RunId,
    pub attempt_id: Option<AttemptId>,
    pub ordinal: i64,
    pub kind: TurnItemKind,
    pub status: TurnItemStatus,
    pub source_message_id: Option<MessageId>,
    pub call_id: Option<str>,
    pub text: Option<str>,
    pub payload_json: str,
    pub created_at: EpochMs,
    pub updated_at: EpochMs,
}
```

#### `DelegatedTask`, `DelegatedCompletionCohort`, and `RuntimeRequest`

```blood
@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum DelegationMode {
    Async,
    Wait,
    /// Fire-and-forget handoff (`r02` P3): detached root, no cohort wake; requires human approval when agent-initiated.
    Handoff,
}

@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum CompletionWake {
    SettledOnly,
    Always,
    /// Wakes parent ONLY when the task's `spawn_group` resolves (`r17` P1).
    OnJoin,
    /// Wakes parent immediately only for questions/failures/unreported stops; normal completions go to board (`r08` P1).
    AttentionOnly,
    /// Records to board only; parent wakes only via last-stop alarm or explicit read (`r08` P1).
    BoardOnly,
}

@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum DelegatedTaskStatus {
    Pending,
    Running,
    WaitingForInput,
    Completed,
    Failed,
    Cancelled,
}

@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum CompletionDeliveryState {
    Pending,
    Claimed,
    Delivered,
    Acknowledged,
    Disposed,
}

@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum CohortDisposition {
    Open,
    Stopped,
    Disposed,
}

@derive(Eq, Show, std.Json)
pub struct CohortDelivery {
    pub generation: i64,
    pub message_id: MessageId,
    pub task_ids: Vec<TaskId>,
}

@derive(Eq, Show, std.Json)
pub struct DelegatedCompletionCohort {
    pub disposition: CohortDisposition,
    pub reopened_after_stop: bool,
    pub next_generation: i64,
    pub delivery: Option<CohortDelivery>,
}

/// Canonical outcome kind (`F-11`, `N-06`): first 6 variants are agent-reportable via
/// `AgentOutcomeKind`; `Stuck` and `EndedWithoutReport` are runtime-only (never accepted from agent JSON).
@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum OutcomeKind {
    Done,
    Partial,
    Blocked,
    Failed,
    Cancelled,
    NeedsDecision,
    /// Runtime-only: `ProgressGuard` terminated the run as stuck (§5.9).
    Stuck,
    /// Runtime-only: delegated child exited normally without calling `report_outcome` (§6.5).
    EndedWithoutReport,
}

/// Strictly narrowed agent-wire outcome kind (`N-06`): excludes runtime-only `Stuck` and `EndedWithoutReport`.
@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum AgentOutcomeKind {
    Done,
    Partial,
    Blocked,
    Failed,
    Cancelled,
    NeedsDecision,
}

@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum Provenance {
    ObservedByRuntime,
    ClaimedByAgent,
}

@derive(Eq, Show, std.Json)
@std.Json(deny_unknown_fields)
pub struct EvidenceRef {
    pub kind: str,
    pub subject_ref: str,
    pub summary: str,
    pub provenance: Provenance,
}

/// Wire-safe agent evidence (`N-06`): omits `provenance` so lowering unconditionally stamps `ClaimedByAgent`.
@derive(Eq, Show, std.Json)
@std.Json(deny_unknown_fields)
pub struct AgentEvidence {
    pub kind: str,
    pub subject_ref: str,
    pub summary: str,
}

/// Wire-safe agent outcome report (`N-06`): omits `attempt_id` (bound by StoreWriter from active attempt)
/// and restricts `kind` to the 6 agent-reportable variants.
@derive(Eq, Show, std.Json)
@std.Json(deny_unknown_fields)
pub struct AgentOutcomeReport {
    pub kind: AgentOutcomeKind,
    pub summary: str,
    pub remaining: Option<str>,
    pub evidence: Vec<AgentEvidence>,
    pub follow_ups: Vec<str>,
}

/// Authoritative stored outcome report (`F-11`, `N-06`).
/// `attempt_id` is `None` during lowering and bound by `StoreWriter` from `runs.active_attempt_id`.
@derive(Eq, Show, std.Json)
@std.Json(deny_unknown_fields)
pub struct OutcomeReport {
    pub attempt_id: Option<AttemptId>,
    pub kind: OutcomeKind,
    pub summary: str,
    pub remaining: Option<str>,
    pub evidence: Vec<EvidenceRef>,
    pub follow_ups: Vec<str>,
}

@derive(Eq, Show, std.Json)
pub struct DelegatedTaskProjection {
    pub id: TaskId,
    pub parent_thread_id: ThreadId,
    pub parent_run_id: RunId,
    /// Local child thread OR remote home environment (`r21` P2, I-13).
    pub child: ChildRef,
    pub spawn_group_id: Option<SpawnGroupId>,
    /// Optional dependency group that must resolve before this task launches (`r17` P1).
    pub start_after_group_id: Option<SpawnGroupId>,
    pub client_request_id: Option<str>,
    pub role_id: RoleId,
    pub mode: DelegationMode,
    pub completion_wake: CompletionWake,
    /// When true, stopping the parent cohort keeps this task open instead of disposing it (DEF-18 / D14).
    pub keep_open_on_stop: bool,
    pub status: DelegatedTaskStatus,
    pub completion_delivery: CompletionDeliveryState,
    pub delivery_generation: Option<i64>,
    pub delivery_retry_count: u32,
    pub outcome_json: Option<str>,
    pub result_summary: Option<str>,
    pub structured_output_json: Option<str>,
    pub error_message: Option<str>,
    pub created_at: EpochMs,
    pub updated_at: EpochMs,
    pub ended_at: Option<EpochMs>,
}

@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum RuntimeRequestKind {
    Approval,
    UserQuestion,
    Elicitation,
    SecretRequest,
}

@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum RuntimeRequestStatus {
    Pending,
    Answered,
    Cancelled,
    Expired,
}

/// How a pending runtime request may be answered (UserQuestions survive restart as `Message`).
@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum RuntimeRequestResponseMode {
    Live,
    Message,
    NotResumable,
}

/// Tracks whether an already-recorded answer actually reached the provider (`r20` D2).
@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum AnswerDeliveryState {
    Recorded,
    Delivered,
    Undeliverable,
}

@derive(Eq, Show, std.Json)
pub struct RuntimeRequestProjection {
    pub id: RequestId,
    pub thread_id: ThreadId,
    pub run_id: RunId,
    pub attempt_id: AttemptId,
    pub kind: RuntimeRequestKind,
    pub status: RuntimeRequestStatus,
    pub response_mode: RuntimeRequestResponseMode,
    pub answer_delivery: Option<AnswerDeliveryState>,
    pub escalated_to_thread_id: Option<ThreadId>,
    pub escalated_from_task_id: Option<TaskId>,
    /// Native provider child ID if a native subagent originated this request (`r13` P3).
    pub requested_by_native_id: Option<str>,
    pub asking_started_modes: ExecutionModes,
    pub answered_by_kind: Option<str>,
    pub answered_by_id: Option<str>,
    pub rule_id: Option<str>,
    pub subject_digest: Option<str>,
    pub expires_at: Option<EpochMs>,
    pub payload_json: str,
    /// Non-secret answers only; `SecretRequest` persists only opaque `SecretHandleId` metadata.
    pub answer_json: Option<str>,
    pub created_at: EpochMs,
    pub resolved_at: Option<EpochMs>,
}
```

#### `EffectOutboxEntry`, `Command`, `DomainEvent`, and `CommandReceipt`

```blood
@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum EffectLane {
    Control,
    Turns,
    Titles,
    Housekeeping,
}

@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum EffectStatus {
    Pending,
    Running,
    Completed,
    Failed,
    Cancelled,
}

/// Closed admission class promoted onto `effect_outbox` and `effect_runnable_heads`
/// so lane claim SQL enforces interrupt reserves, foreground reserves, and quota paging directly (B8).
@derive(Copy, Eq, Hash, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum AdmissionClass {
    Interrupt,   // Control lane: ProviderTurnInterrupt, DelegatedTasksStop, RuntimeRequestRespond
    Foreground,  // Turns lane: non-subagent (root/forked) threads
    Delegate,    // Turns lane: subagent threads
    Other,       // Control non-interrupt, Titles, Housekeeping, threadless/unknown
}

/// Open persisted effect catalog (`§3.1`, P2-10): 24 known variants partitioned strictly
/// into PROCESS_BOUND (7) and REPLAY_SAFE (17), plus `Unknown(str)` for forward-compatible
/// reads of rows written by a newer binary (never constructed by writers; rejected by strict wire codecs).
@derive(Eq, Hash, Show)
pub enum EffectKind {
    // --- PROCESS_BOUND (7): cancelled (pending + running) on process loss ---
    ApplyModelSelection,
    ApplyThreadTitle,
    ProviderTurnStart,
    ProviderTurnInterrupt,
    ProviderTurnSteer,
    ProviderTurnRestart,
    RuntimeRequestRespond,
    // --- REPLAY_SAFE (17): requeued running -> pending on process loss (unless attempt_count >= max_attempts -> crash_loop) ---
    ProviderRuntimeContinue,
    ProviderThreadDetach,
    ProviderThreadRollback,
    CheckpointCapture,
    DelegatedTasksStop,
    ThreadTitleGenerate,
    WorktreeCleanup,
    CheckpointPrune,
    ThreadArtifactsCleanup,
    EventLogPrune,
    DeletedThreadPurge,
    IsolationPrepare,      // durable workspace prepare w/ linear StepPermit (DEF-14, R18 P1)
    ObligationUndo,        // saga compensation in reverse ordinal order; exempt from stop cancel (R16 P1)
    PendingSettleScript,   // executes pending_settle_scripts rows (DEF-18 / D11)
    DelegatedTaskLaunch,   // launches tasks gated by start_after_group_id OR remote peer child launches (R17 P1, R21 P3)
    HostCheckRun,          // deterministic host verification check producing check_receipts (R07 P2, R20 P4)
    /// Core-owned extension effect validated against `OrchestratorConfig.registered_ext_effect_kinds` (I-16, R25 §5).
    /// Runs on `Housekeeping`, never bypasses, requires atomic terminal failure settlement.
    Ext { name: str },
    /// Decode-only forward compatibility for unknown persisted effect kinds (claimed on Housekeeping
    /// and settled `failed` with `failure_class = 'undecodable'`).
    Unknown(str),
}
impl std.Json for EffectKind { ... }

pub fn effect_is_process_bound(k: EffectKind) -> bool {
    match k {
        EffectKind.ApplyModelSelection
        | EffectKind.ApplyThreadTitle
        | EffectKind.ProviderTurnStart
        | EffectKind.ProviderTurnInterrupt
        | EffectKind.ProviderTurnSteer
        | EffectKind.ProviderTurnRestart
        | EffectKind.RuntimeRequestRespond => true,
        _ => false,
    }
}

@derive(Eq, Show, std.Json)
pub struct EffectOutboxEntry {
    pub id: EffectId,
    pub seq_order: i64,
    pub lane: EffectLane,
    pub admission_class: AdmissionClass,
    pub kind: EffectKind,
    pub status: EffectStatus,
    pub thread_id: Option<ThreadId>,
    pub run_id: Option<RunId>,
    pub attempt_id: Option<AttemptId>,
    /// Populated on `Turns` effects for SQL/keyset-paged provider quota filtering (B8).
    pub provider_instance_id: Option<ProviderInstanceId>,
    pub model: Option<str>,
    /// Promoted flag: `false` when `ProviderThreadRollback` has `restore_files = 0` (chat-only rollback, Bypass 2; `F-16`).
    pub restore_files: bool,
    /// Promoted flag: true for bulk cleanup of deleted threads (deprioritized behind live work).
    pub deleted_thread_cleanup: bool,
    pub dedupe_key: Option<str>,
    pub priority: i64,
    /// Incremented at claim time (refunded on clean shutdown; >= max_attempts on process loss -> `crash_loop`, DEF-16).
    pub attempt_count: u32,
    pub max_attempts: u32,
    pub payload_v: u32,
    pub failure_class: Option<str>, // transient_exhausted | refused | undecodable | crash_loop
    pub redrive_count: u32,
    pub resolved_at: Option<EpochMs>,
    pub resolution_note: Option<str>,
    pub available_at: EpochMs,
    pub claimed_at: Option<EpochMs>,
    pub completed_at: Option<EpochMs>,
    pub payload_json: str,
    pub last_error: Option<str>,
    pub created_at: EpochMs,
}

@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum ReceiptStatus {
    Accepted,
    Rejected,
}

@derive(Eq, Show, std.Json)
pub struct CommandReceipt {
    pub command_id: CommandId,
    pub command_type: str,
    pub thread_id: Option<ThreadId>,
    pub actor_kind: str,
    pub actor_id: str,
    /// SHA-256 hex digest of canonical command payload (detects conflicting client_request_id reuse).
    pub payload_hash: str,
    pub status: ReceiptStatus,
    pub result_sequence: Sequence,
    pub result_json: Option<str>,
    pub error_code: Option<str>,
    pub created_at: EpochMs,
}

/// Typed follow-up intent for `SubmitMessage` / `PromoteQueuedRun` (`r07`/`r13`/`r20` §3.4).
@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum FollowUpIntent {
    Steer,
    SteerOrQueue,
    Queue,
    InterruptNow,
}

/// Server-resolved disposition for a follow-up submission.
@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum Disposition {
    StartedNow,
    SteeredLive,
    Queued,
    InterruptedAndStarted,
    RejectedQueueFull,
}

@derive(Eq, Show, std.Json)
@std.Json(deny_unknown_fields)
pub struct BatchApprovalItem {
    pub thread_id: ThreadId,
    pub request_id: RequestId,
    pub expected_subject_digest: str,
}

@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum JoinKind {
    Each,
    All,
    Any,
    Quorum,
}

@derive(Eq, Show, std.Json)
@std.Json(deny_unknown_fields)
pub struct JoinSpec {
    pub join_kind: JoinKind,
    pub quorum: Option<u32>,
    pub cancel_losers: bool,
    pub deadline_ms: EpochMs, // MANDATORY (I-14: no unbounded joins)
}

@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum ArtifactScopeKind {
    Thread,
    Root,
    Project,
}

@derive(Eq, Show, std.Json)
@std.Json(deny_unknown_fields)
pub struct ArtifactVersionRef {
    pub artifact_id: ArtifactId,
    pub version: i64,
}

@derive(Eq, Show, std.Json)
pub struct ArtifactRef {
    pub artifact_id: ArtifactId,
    pub scope_kind: ArtifactScopeKind,
    pub scope_id: str,
    pub name: str,
    pub kind: str,
    pub version: i64,
    pub media_type: str,
    pub sha256: str,
    pub byte_len: i64,
    pub token_estimate: i64,
    pub summary: str,
}

@derive(Eq, Show, std.Json)
@std.Json(deny_unknown_fields)
pub struct CheckSpec {
    pub check_id: str,
    pub kind: str,
    pub argv: Vec<str>,
    pub timeout_ms: u64,
    pub required_for_gate: bool,
}

@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum ProgressPhase {
    Planning,
    Implementing,
    Verifying,
    Blocked,
    Finalizing,
}

@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum WaitKind {
    Timer,
    Signal,
    Join,
}

@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum GateOnExpiry {
    StayBlocked,
    Deny,
    /// Forbidden when `human_only == true` (fail-closed under lock).
    UseDefault,
}

@derive(Eq, Show, std.Json)
@std.Json(tag: "kind", rename_all: "snake_case", deny_unknown_fields)
pub enum ForkPoint {
    Head,
    AtRun { run_id: RunId },
    AtItem { run_id: RunId, max_item_ordinal: i64 },
}

@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum ForkFiles {
    SharedWorkspace,
    NewWorktree,
    ReflinkClone,
}

@derive(Eq, Show, std.Json)
@std.Json(deny_unknown_fields)
pub struct BudgetLimits {
    pub limit_turns: Option<i64>,
    pub limit_spawns: Option<i64>,
    pub limit_tool_calls: Option<i64>,
    pub limit_tokens: Option<i64>,
    pub limit_microusd: Option<i64>,
    pub deadline_at: Option<EpochMs>,
}

@derive(Eq, Show, std.Json)
pub struct ContextUsage {
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cached_input_tokens: i64,
    pub context_window_tokens: Option<i64>,
    pub context_used_tokens: Option<i64>,
    pub cache_ttl_ms: Option<i64>,
}

/// Closed state-machine enum for read-only native provider subagents (`F-07`, matches `ck_native_child_state`).
@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum NativeChildState {
    Running,
    RequiresAction,
    Idle,
    Completed,
    Failed,
    Cancelled,
    Unknown,
}

@derive(Eq, Show, std.Json)
pub struct NativeChildRun {
    pub native_id: str,
    pub parent_native_id: Option<str>,
    pub state: NativeChildState,
    pub holds_completion: bool,
    pub can_cancel: bool,
    pub tokens_used: Option<i64>,
    pub title: Option<str>,
    pub workspace_root: Option<str>,
    pub error_message: Option<str>,
}

/// Complete definitions of all remaining closed state-machine enums named in §3.1 (`F-06`, `F-12`, `N-09`),
/// each matching its exact §4.2 DDL `CONSTRAINT ck_*` value set verbatim.
@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum AttentionState { Open, Snoozed, Resolved }

@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum BlockReason {
    OutcomeUnknown,
    CrashReview,
    AnswerUndelivered,
    StuckObligation,
    StuckSuspected,
    BudgetExhausted,
    ReviewGateBlocked,
    RemoteUnreachable,
    PolicyDenialBudget,
}

@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum BudgetState { Open, WrapUp, Latched, Closed }

@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum CheckVerdict { Passed, Failed, TimedOut, Lost }

@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum CompactionState { Preparing, Ready, Applying, Applied, Failed, Invalidated }

@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum CompactionTier { Background, Idle, Hard, Manual }

@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum DecisionGateStatus { Pending, Resolved, TimedOut, Cancelled }

@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum HoldClass { ProcessBound, Durable }

@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum JoinStatus { Open, Satisfied, Unsatisfiable, Expired, Stopped }

@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum ObligationState { Intended, Held, Transferred, Undoing, Undone, Stuck }

@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum RemoteLaunchState { Intent, Sent, Accepted, Refused, OutcomeUnknown }

@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum ReviewGateState { Pending, Approved, Waived, Blocked }

@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum TransferKind { Fork, ProviderHandoff, MergeBack, SubagentSpawn, Import }

@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum TransferStatus { Pending, Delivering, Uncertain, Consumed, Superseded, Failed }

@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum WaitState { Armed, Fired, TimedOut, Cancelled }

/// Pure value DTOs shared across `orch.core`, `orch.store`, and `orch.runtime` (`F-04`, `F-14`).
/// Declared in `namespace orch.core` so lower layers never depend upward on `orch.runtime`.
@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum SelectionTransitionSupport {
    /// Adapter switches model/options inside the live session without restarting.
    InSession,
    /// Adapter must restart session and resume via `native_thread_ref`.
    RestartAndResume,
    /// Adapter requires a brand-new session + durable context handoff.
    CreateWithHandoff,
    /// Explicit fail-closed rejection (also default if adapter omits declaration).
    Unsupported,
}

@derive(Eq, Show, std.Json)
@std.Json(deny_unknown_fields)
pub struct ContextCapabilities {
    pub supports_native_fork: bool,
    pub supports_prepared_compaction: bool,
    pub supports_inject_history: bool,
    pub default_cache_ttl_ms: Option<i64>,
    pub provider_compacts_at_pct: Option<u8>,
}

/// Non-Copy because `driver_kind` carries `DriverKind.Unknown(str)`.
@derive(Eq, Show, std.Json)
@std.Json(deny_unknown_fields)
pub struct ProviderCapabilities {
    pub driver_kind: DriverKind,
    pub native_ref_strength: NativeRefStrength,
    pub model_switch_support: SelectionTransitionSupport,
    pub mode_switch_support: SelectionTransitionSupport,
    pub workspace_switch_support: SelectionTransitionSupport,
    pub supports_steer: bool,
    /// True only if steer emits an explicit provider delivery receipt distinct from RPC ack.
    pub steer_has_delivery_receipt: bool,
    /// True if `RuntimeRequestRespond` can be sent while a `ProviderTurnSteer` RPC is in flight (DEF-09).
    pub supports_concurrent_request_reply: bool,
    pub supports_mcp_http: bool,
    pub supports_mcp_stdio: bool,
    pub supports_native_child_work: bool,
    pub supports_usage_limit_hints: bool,
    pub supports_elicitation: bool,
    pub supports_activity_probe: bool,
    pub context_caps: ContextCapabilities,
    pub close_session_on_stop: bool,
}

@derive(Eq, Show)
pub struct RuntimeRequestOpenPayload {
    pub request_id: RequestId,
    pub kind: RuntimeRequestKind,
    pub subject: Subject,
    pub subject_digest: str,
    pub payload_json: str,
}

@derive(Eq, Show, std.Json)
pub struct CheckpointRef {
    pub checkpoint_id: CheckpointId,
    pub provider_kind: CheckpointProviderKind,
    pub external_ref: str,
}

@derive(Eq, Show, std.Json)
pub struct IsolationHandle {
    pub workspace_id: WorkspaceId,
    pub kind: IsolationKind,
    pub workspace_root: str,
    pub isolation_ref: Option<str>,
    pub branch: Option<str>,
    pub lock_token: str,
}

@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum WaitReason {
    OwnRunActive,
    QueuedLocal,
    HeldRunReview,
    UsageLimitParked,
    ChildTasksRunning,
    NativeChildrenRunning,
    JoinGroupPending,
    ArmedWaitTimerOrSignal,
    DecisionGateOpen,
    ExtensionHold,
    ApprovalPending,
    RemoteUnreachable,
}

@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum NextAction {
    WaitForWake,
    ReadResult,
    AnswerQuestion,
    AwaitHumanApproval,
    ReleaseOrCancelHeldRun,
    CheckRemotePeer,
    None,
}

@derive(Eq, Show, std.Json)
@std.Json(tag: "kind", rename_all: "snake_case")
pub enum Subject {
    FileWrite { canonical_path: str, is_new: bool },
    FileRead { canonical_path: str },
    Command { argv: Vec<str>, cwd: str, is_opaque_shell: bool },
    Network { host: str, port: u16, method: str },
    McpTool { server: str, tool: str, effect_class: str },
    SecretAccess { label: str },
    Irreversible { action: str, target: str },
    UnknownTarget { raw_summary: str },
}

@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum PolicyVerdict {
    Allow,
    AskHuman,
    Deny,
}

/// Timeout policy for unattended requests/gates: deliberately has NO `Allow` variant (I-10 / R20 P3).
@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum OnTimeout {
    Deny,
    PauseThread,
    CancelRun,
}
```

```blood
/// Strict wire Command envelope for Human / System / Peer callers (`@std.Json(deny_unknown_fields)`
/// applied recursively to every reachable type). Authority and ceilings come strictly from
/// server-verified `AuthContext` passed alongside `Command`—NEVER from wire fields.
@derive(Eq, Show, std.Json)
@std.Json(tag: "type", rename_all: "snake_case", deny_unknown_fields)
pub enum Command {
    CreateProject {
        command_id: CommandId,
        project_id: ProjectId,
        root_path: str,
        display_name: str,
        identity_hash: Option<str>,
        metadata_json: Option<str>,
    },
    CreateThread {
        command_id: CommandId,
        project_id: ProjectId,
        thread_id: ThreadId,
        kind: ThreadKind,
        model_selection: ModelSelection,
        execution_modes: ExecutionModes,
        workspace_root: str,
        title: Option<str>,
    },
    UpdateThreadMeta {
        command_id: CommandId,
        thread_id: ThreadId,
        title: std.FieldPatch<str> = .Unchanged,
        model_selection: Option<ModelSelection>,
        execution_modes: Option<ExecutionModes>,
    },
    SubmitMessage {
        command_id: CommandId,
        thread_id: ThreadId,
        run_id: RunId,
        queue_lane: QueueLane,
        intent: FollowUpIntent,
        prompt: str,
        attachments_json: Option<str>,
        requested_modes: Option<ExecutionModes>,
        requested_model: Option<ModelSelection>,
        output_schema_json: Option<str>,
    },
    ReleaseHeldRun {
        command_id: CommandId,
        thread_id: ThreadId,
        run_id: RunId,
    },
    MoveQueuedRun {
        command_id: CommandId,
        thread_id: ThreadId,
        run_id: RunId,
        before_run_id: Option<RunId>,
        after_run_id: Option<RunId>,
    },
    EditQueuedRun {
        command_id: CommandId,
        thread_id: ThreadId,
        run_id: RunId,
        expected_sequence: Sequence,
        prompt: str,
        requested_modes: Option<ExecutionModes>,
        requested_model: Option<ModelSelection>,
    },
    BeginQueuedRunEdit {
        command_id: CommandId,
        thread_id: ThreadId,
        run_id: RunId,
    },
    EndQueuedRunEdit {
        command_id: CommandId,
        thread_id: ThreadId,
        run_id: RunId,
    },
    CancelQueuedRun {
        command_id: CommandId,
        thread_id: ThreadId,
        run_id: RunId,
    },
    PromoteQueuedRun {
        command_id: CommandId,
        thread_id: ThreadId,
        run_id: RunId,
        intent: FollowUpIntent,
    },
    HoldQueue {
        command_id: CommandId,
        thread_id: ThreadId,
        held: bool,
    },
    SteerRun {
        command_id: CommandId,
        thread_id: ThreadId,
        run_id: RunId,
        expected_attempt_id: Option<AttemptId>,
        message: str,
    },
    /// Send follow-up guidance to a LIVE delegated child task (steers if supported, else queues).
    MessageTask {
        command_id: CommandId,
        task_id: TaskId,
        expected_attempt_id: Option<AttemptId>,
        message: str,
    },
    InterruptRun {
        command_id: CommandId,
        thread_id: ThreadId,
        run_id: RunId,
        reason: Option<str>,
    },
    /// Human-only command (requires `HumanAuthority` on `WriteReq.CommitCommand.human_auth`, `F-02`):
    /// answers `Approval`, `SecretRequest`, `Elicitation`, or `UserQuestion`.
    /// Plaintext secret values never enter `answer_json` (in-memory `SecretHandleId` only).
    AnswerRuntimeRequest {
        command_id: CommandId,
        thread_id: ThreadId,
        request_id: RequestId,
        expected_subject_digest: Option<str>,
        answer_json: str,
    },
    /// Separate command handler path for answering `RuntimeRequestKind.UserQuestion` ONLY (`F-02`).
    /// StoreWriter rejects unless `request.kind == UserQuestion` and target thread is caller's own
    /// thread or a descendant — never touching `Approval`/`SecretRequest` or `HumanAuthority`.
    AnswerUserQuestion {
        command_id: CommandId,
        thread_id: ThreadId,
        request_id: RequestId,
        answers_json: str,
    },
    /// Human-only explicit-ID batch approval (max 32 items; forbids `OpaqueShell`/`Irreversible`/`SecretRequest`).
    AnswerRequestBatch {
        command_id: CommandId,
        items: Vec<BatchApprovalItem>,
        decision: str,
        feedback: Option<str>,
    },
    DelegateTask {
        command_id: CommandId,
        task_id: TaskId,
        /// Trusted parent binding used ONLY by `Principal.Human`/`System` (verified against stored grant);
        /// ignored/bound from `AuthContext.principal` for `Principal.Agent` (DEF-18 / D8).
        parent_thread_id: Option<ThreadId>,
        parent_run_id: Option<RunId>,
        child_thread_id: Option<ThreadId>,
        child_run_id: Option<RunId>,
        target_environment: Option<EnvironmentId>,
        /// Optional existing finished child thread for tracked follow-up tasks.
        reuse_child_thread_id: Option<ThreadId>,
        profile_name: Option<str>,
        role_id: RoleId,
        mode: DelegationMode,
        completion_wake: Option<CompletionWake>,
        keep_open_on_stop: bool,
        task_prompt: str,
        target_model: Option<ModelSelection>,
        requested_modes: Option<ExecutionModes>,
        isolation: IsolationKind,
        base_ref: Option<str>,
        spawn_group_id: Option<SpawnGroupId>,
        join_spec: Option<JoinSpec>,
        start_after_group_id: Option<SpawnGroupId>,
        input_artifacts: Vec<ArtifactVersionRef>,
        checks: Vec<CheckSpec>,
        client_request_id: Option<str>,
        output_schema_json: Option<str>,
    },
    CancelDelegatedTask {
        command_id: CommandId,
        task_id: TaskId,
        reason: Option<str>,
    },
    CancelSpawnGroup {
        command_id: CommandId,
        spawn_group_id: SpawnGroupId,
        reason: Option<str>,
    },
    SubmitRunOutput {
        command_id: CommandId,
        thread_id: ThreadId,
        run_id: RunId,
        output_json: str,
    },
    ReportOutcome {
        command_id: CommandId,
        thread_id: ThreadId,
        run_id: RunId,
        report: OutcomeReport,
    },
    ReportProgress {
        command_id: CommandId,
        thread_id: ThreadId,
        expected_revision: i64,
        phase: ProgressPhase,
        text: str,
    },
    ArmWait {
        command_id: CommandId,
        wait_id: WaitId,
        thread_id: ThreadId,
        run_id: RunId,
        kind: WaitKind,
        due_at: EpochMs,
        signal_name: Option<str>,
        spawn_group_id: Option<SpawnGroupId>,
        note_text: Option<str>,
    },
    CancelWait {
        command_id: CommandId,
        wait_id: WaitId,
    },
    /// Human/System only (NEVER in `AgentCommand`; payload capped at 64 KiB and framed as `UntrustedText`).
    DeliverSignal {
        command_id: CommandId,
        thread_id: ThreadId,
        name: str,
        payload_json: str,
    },
    OpenDecisionGate {
        command_id: CommandId,
        gate_id: GateId,
        thread_id: ThreadId,
        task_id: Option<TaskId>,
        human_only: bool,
        question: str,
        options_json: str,
        expires_at: EpochMs,
        on_expiry: GateOnExpiry,
    },
    ResolveDecisionGate {
        command_id: CommandId,
        gate_id: GateId,
        resolution_json: str,
    },
    PublishArtifact {
        command_id: CommandId,
        artifact_id: ArtifactId,
        scope_kind: ArtifactScopeKind,
        scope_id: str,
        name: str,
        kind: str,
        expected_version: i64,
        media_type: str,
        summary: str,
        sha256: str,
        byte_len: i64,
        token_estimate: i64,
        inline_body_b64: Option<str>,
    },
    RetireArtifact {
        command_id: CommandId,
        artifact_id: ArtifactId,
        expected_version: i64,
    },
    /// Human-only promotion of a `root` artifact into long-lived `project` memory (`r22` §3.4).
    PromoteArtifact {
        command_id: CommandId,
        artifact_id: ArtifactId,
        version: i64,
    },
    ForkThread {
        command_id: CommandId,
        source_thread_id: ThreadId,
        new_thread_id: ThreadId,
        point: ForkPoint,
        files: ForkFiles,
        target_model: Option<ModelSelection>,
    },
    MergeBack {
        command_id: CommandId,
        fork_thread_id: ThreadId,
        note: Option<str>,
    },
    CompactThread {
        command_id: CommandId,
        thread_id: ThreadId,
        instructions: Option<str>,
    },
    CreateBudgetScope {
        command_id: CommandId,
        scope_id: BudgetScopeId,
        parent_scope_id: Option<BudgetScopeId>,
        root_thread_id: ThreadId,
        owner_kind: str,
        owner_id: str,
        carved: bool,
        limits: BudgetLimits,
    },
    /// Human-only (`HumanAuthority`): raises or unlatches a budget scope (I-14).
    AdjustBudgetScope {
        command_id: CommandId,
        scope_id: BudgetScopeId,
        new_limits: BudgetLimits,
        unlatch: bool,
    },
    /// Human-only (`HumanAuthority`): durable global automation pause kill-switch (I-14).
    SetAutomationPaused {
        command_id: CommandId,
        paused: bool,
        reason: str,
    },
    /// Human-only (`HumanAuthority`): triage `failed` outbox rows (DEF-16, R16 P4).
    RedriveEffect {
        command_id: CommandId,
        effect_id: EffectId,
    },
    DismissEffect {
        command_id: CommandId,
        effect_id: EffectId,
        reason: str,
    },
    /// Human-only shared attention watermarks (`r05` P1, `r10` P2, `r20` P1).
    MarkSeen {
        command_id: CommandId,
        thread_id: ThreadId,
        sequence: Sequence,
    },
    MarkUnread {
        command_id: CommandId,
        thread_id: ThreadId,
    },
    SnoozeAttention {
        command_id: CommandId,
        attention_id: AttentionId,
        until: EpochMs,
    },
    DismissAttention {
        command_id: CommandId,
        attention_id: AttentionId,
        reason: str,
    },
    /// Human-only review gate waiver or approval bound to exact tree hash (`r20` P4).
    ApproveReviewGate {
        command_id: CommandId,
        thread_id: ThreadId,
        seen_subject_ref: str,
    },
    WaiveReviewGate {
        command_id: CommandId,
        thread_id: ThreadId,
        reason: str,
    },
    /// Batched review comments delivered atomically as one run (`r05` P5, `r20` §3.6).
    SubmitReview {
        command_id: CommandId,
        thread_id: ThreadId,
        run_id: RunId,
        base_subject_ref: str,
        comments_json: str,
    },
    RollbackThread {
        command_id: CommandId,
        thread_id: ThreadId,
        target_run_id: RunId,
        restore_files: bool,
        per_file_cas: bool,
    },
    SettleThread {
        command_id: CommandId,
        thread_id: ThreadId,
    },
    ArchiveThread {
        command_id: CommandId,
        thread_id: ThreadId,
        archived: bool,
    },
    DeleteThread {
        command_id: CommandId,
        thread_id: ThreadId,
        delete_worktree: bool,
        discard_uncommitted: bool,
        skip_teardown: bool,
        expected_risk_digest: Option<str>,
    },
}

/// Strictly narrower wire command set reachable by `Principal.Agent` over MCP/tools.
/// Parent/caller thread & run identity and mode ceilings are bound strictly from `AuthContext`.
@derive(Eq, Show, std.Json)
@std.Json(tag: "type", rename_all: "snake_case", deny_unknown_fields)
pub enum AgentCommand {
    DelegateTask {
        command_id: CommandId,
        task_id: TaskId,
        child_thread_id: Option<ThreadId>,
        child_run_id: Option<RunId>,
        target_environment: Option<EnvironmentId>,
        reuse_child_thread_id: Option<ThreadId>,
        profile_name: Option<str>,
        role_id: RoleId,
        mode: DelegationMode,
        completion_wake: Option<CompletionWake>,
        keep_open_on_stop: bool,
        task_prompt: str,
        target_model: Option<ModelSelection>,
        requested_modes: Option<ExecutionModes>,
        isolation: IsolationKind,
        base_ref: Option<str>,
        spawn_group_id: Option<SpawnGroupId>,
        join_spec: Option<JoinSpec>,
        start_after_group_id: Option<SpawnGroupId>,
        input_artifacts: Vec<ArtifactVersionRef>,
        checks: Vec<CheckSpec>,
        client_request_id: Option<str>,
        output_schema_json: Option<str>,
    },
    CancelDelegatedTask {
        command_id: CommandId,
        task_id: TaskId,
        reason: Option<str>,
    },
    CancelSpawnGroup {
        command_id: CommandId,
        spawn_group_id: SpawnGroupId,
        reason: Option<str>,
    },
    /// Send follow-up guidance to a LIVE descendant task (`r25` G11; steers if supported, else queues).
    MessageTask {
        command_id: CommandId,
        task_id: TaskId,
        expected_attempt_id: Option<AttemptId>,
        message: str,
    },
    SubmitRunOutput {
        command_id: CommandId,
        output_json: str,
    },
    ReportOutcome {
        command_id: CommandId,
        report: AgentOutcomeReport,
    },
    ReportProgress {
        command_id: CommandId,
        expected_revision: i64,
        phase: ProgressPhase,
        text: str,
    },
    ArmWait {
        command_id: CommandId,
        wait_id: WaitId,
        kind: WaitKind,
        due_at: EpochMs,
        signal_name: Option<str>,
        spawn_group_id: Option<SpawnGroupId>,
        note_text: Option<str>,
    },
    CancelWait {
        command_id: CommandId,
        wait_id: WaitId,
    },
    PublishArtifact {
        command_id: CommandId,
        artifact_id: ArtifactId,
        scope_kind: ArtifactScopeKind, // `Project` rejected under lock (human-only)
        name: str,
        kind: str,
        expected_version: i64,
        media_type: str,
        summary: str,
        sha256: str,
        byte_len: i64,
        token_estimate: i64,
        inline_body_b64: Option<str>,
    },
    RetireArtifact {
        command_id: CommandId,
        artifact_id: ArtifactId,
        expected_version: i64,
    },
    /// Strictly limited to `RuntimeRequestKind.UserQuestion` on caller's own/descendant threads.
    /// NEVER routes to `Approval` or `SecretRequest` (split command handler; `r20` P3).
    AnswerUserQuestion {
        command_id: CommandId,
        target_thread_id: Option<ThreadId>,
        request_id: RequestId,
        answers_json: str,
    },
}

/// Canonical pure lowering from `AuthContext + move AgentCommand -> Command` (`B10`, `F-02`, `N-04`, `N-06`).
/// Binds caller thread/run/root identity strictly via owning `caller.principal()` accessor
/// (NEVER from wire JSON) and refuses any non-`Principal.Agent` caller.
/// Stamps `Provenance.ClaimedByAgent` on all agent evidence and lowers `AnswerUserQuestion`
/// to dedicated `Command.AnswerUserQuestion` (never `Command.AnswerRuntimeRequest`).
pub fn lower_agent_command(
    caller: AuthContext,
    move cmd: AgentCommand,
) -> Command fails { InvalidAgentMapping } {
    let Principal.Agent { thread_id: caller_thread_id, run_id: caller_run_id, root_thread_id } = caller.principal() else {
        fail InvalidAgentMapping { code: "unauthorized_principal", message: "AgentCommand requires Principal.Agent" }
    }
    match move cmd {
        AgentCommand.DelegateTask {
            command_id, task_id, child_thread_id, child_run_id, target_environment,
            reuse_child_thread_id, profile_name, role_id, mode, completion_wake,
            keep_open_on_stop, task_prompt, target_model, requested_modes, isolation,
            base_ref, spawn_group_id, join_spec, start_after_group_id, input_artifacts,
            checks, client_request_id, output_schema_json,
        } => Command.DelegateTask {
            command_id, task_id,
            parent_thread_id: .Some(caller_thread_id),
            parent_run_id: .Some(caller_run_id),
            child_thread_id, child_run_id, target_environment,
            reuse_child_thread_id, profile_name, role_id, mode, completion_wake,
            keep_open_on_stop, task_prompt, target_model, requested_modes, isolation,
            base_ref, spawn_group_id, join_spec, start_after_group_id, input_artifacts,
            checks, client_request_id, output_schema_json,
        },
        AgentCommand.CancelDelegatedTask { command_id, task_id, reason } =>
            Command.CancelDelegatedTask { command_id, task_id, reason },
        AgentCommand.CancelSpawnGroup { command_id, spawn_group_id, reason } =>
            Command.CancelSpawnGroup { command_id, spawn_group_id, reason },
        AgentCommand.MessageTask { command_id, task_id, expected_attempt_id, message } =>
            // StoreWriter verifies `task_id` is owned by `caller_thread_id` and steers/queues on child thread.
            Command.MessageTask { command_id, task_id, expected_attempt_id, message },
        AgentCommand.SubmitRunOutput { command_id, output_json } =>
            Command.SubmitRunOutput { command_id, thread_id: caller_thread_id, run_id: caller_run_id, output_json },
        AgentCommand.ReportOutcome { command_id, report } => {
            let kind = match report.kind {
                AgentOutcomeKind.Done          => OutcomeKind.Done,
                AgentOutcomeKind.Partial       => OutcomeKind.Partial,
                AgentOutcomeKind.Blocked       => OutcomeKind.Blocked,
                AgentOutcomeKind.Failed        => OutcomeKind.Failed,
                AgentOutcomeKind.Cancelled     => OutcomeKind.Cancelled,
                AgentOutcomeKind.NeedsDecision => OutcomeKind.NeedsDecision,
            }
            let evidence = Vec.new()
            for e in report.evidence {
                evidence.push(EvidenceRef {
                    kind: e.kind.clone(),
                    subject_ref: e.subject_ref.clone(),
                    summary: e.summary.clone(),
                    provenance: Provenance.ClaimedByAgent, // unconditionally stamped (N-06)
                })
            }
            Command.ReportOutcome {
                command_id,
                thread_id: caller_thread_id,
                run_id: caller_run_id,
                report: OutcomeReport {
                    attempt_id: .None, // bound by StoreWriter from `runs.active_attempt_id` (N-06)
                    kind,
                    summary: report.summary,
                    remaining: report.remaining,
                    evidence,
                    follow_ups: report.follow_ups,
                },
            }
        },
        AgentCommand.ReportProgress { command_id, expected_revision, phase, text } =>
            Command.ReportProgress { command_id, thread_id: caller_thread_id, expected_revision, phase, text },
        AgentCommand.ArmWait { command_id, wait_id, kind, due_at, signal_name, spawn_group_id, note_text } =>
            Command.ArmWait { command_id, wait_id, thread_id: caller_thread_id, run_id: caller_run_id, kind, due_at, signal_name, spawn_group_id, note_text },
        AgentCommand.CancelWait { command_id, wait_id } =>
            Command.CancelWait { command_id, wait_id },
        AgentCommand.PublishArtifact { command_id, artifact_id, scope_kind, name, kind, expected_version, media_type, summary, sha256, byte_len, token_estimate, inline_body_b64 } => {
            if scope_kind == ArtifactScopeKind.Project {
                fail InvalidAgentMapping { code: "unauthorized_scope", message: "Agents may not write project-scoped artifacts directly" }
            }
            let scope_id = match scope_kind {
                ArtifactScopeKind.Thread => ThreadId.as_str(caller_thread_id),
                ArtifactScopeKind.Root => ThreadId.as_str(root_thread_id),
                ArtifactScopeKind.Project => "",
            }
            Command.PublishArtifact { command_id, artifact_id, scope_kind, scope_id, name, kind, expected_version, media_type, summary, sha256, byte_len, token_estimate, inline_body_b64 }
        },
        AgentCommand.RetireArtifact { command_id, artifact_id, expected_version } =>
            Command.RetireArtifact { command_id, artifact_id, expected_version },
        AgentCommand.AnswerUserQuestion { command_id, target_thread_id, request_id, answers_json } =>
            Command.AnswerUserQuestion {
                command_id,
                thread_id: target_thread_id.unwrap_or(caller_thread_id),
                request_id,
                answers_json,
            },
    }
}

@derive(Eq, Show)
pub struct InvalidAgentMapping {
    pub code: str,
    pub message: str,
}

/// Persisted DomainEvent envelope (lenient decode on read; carries actor & causation metadata, R25 C6, F-05).
@derive(Eq, Show, std.Json)
pub struct DomainEvent {
    pub sequence: Sequence,
    pub event_id: EventId,
    pub event_type: str,
    pub schema_v: u32,
    pub actor_kind: str,
    pub actor_id: str,
    pub cause_event_id: Option<EventId>,
    pub thread_id: Option<ThreadId>,
    pub project_id: Option<ProjectId>,
    pub run_id: Option<RunId>,
    pub command_id: Option<CommandId>,
    pub occurred_at: EpochMs,
    pub payload_json: str,
}
```

### 3.3 State Machine Transition Tables & Invariants

#### A. `RunStatus` State Machine

| From | To | Trigger / Guard | Side Effects Enqueued Atomically |
|---|---|---|---|
| *(none)* | `Queued` | `SubmitMessage` / `DelegateTask` / completion cohort wake | None if active run exists; else promoted immediately to `Starting` or queued for drain |
| `Queued` | `Starting` | Queue drain (strictly `queue_held == false` and after prior run's `awaiting_checkpoint_capture == false`) | `ProviderTurnStart` (lane `Turns`) |
| `Queued` | `Cancelled` | `CancelDelegatedTask` / `DeleteThread` / parent cascade | None (no provider work ever started) |
| `Starting` | `Running` | Provider session bound + event consumer installed + `prompt_dispatched_at` committed (`FULL`) + prompt accepted (`prompt_accepted = 1`) | None |
| `Starting` | `Starting` *(rewind)* | Startup recovery: active attempt `prompt_dispatched_at IS NULL`, `!interrupt_requested`, `restart_resend_count < 3` | Increment `restart_resend_count`; enqueue `ProviderTurnRestart` (after `reconcileAfterProcessLoss`) |
| `Starting` | `Queued` *(held)* | `ProviderError.OutcomeUnknown` / `TransportClosed` after `prompt_dispatched_at` OR startup recovery when active/earlier attempt (excluding attempts with `status = 'refused'`) has `prompt_dispatched_at IS NOT NULL` & `prompt_accepted == 0` with no strong native turn ref (OR unclean crash user prompt without `has_unclaimed_shutdown_resend`) | Set `queue_held = 1` for explicit user review (never blindly resend); abandon partial attempt; emit `OutcomeUnknownHeldNotice` |
| `Starting` | `Interrupted` | `InterruptRun` before prompt acceptance | Cancel pending `ProviderTurnStart`; emit `InterruptResult` |
| `Starting` | `Starting` *(refused retry)* | `ProviderBatchUnit.RecordPromptRefused` with `retryable == true` and `restart_resend_count < 3` (`N-05`, `F-01`) | Set `provider_turn_attempts.status = 'refused'`, clear `runs.active_attempt_id = NULL`, increment `restart_resend_count += 1`, cancel all unsettled `Turns` effects of `run_id` in the same transaction (`last_error = 'refused_retry'`; the worker's later `SettleEffect` returns `AlreadyCancelled`), and enqueue `ProviderTurnRestart` (`dedupe_key = "restart:" + run_id`) |
| `Starting` | `Failed` | Non-retryable `RefusedBeforePrompt` (`retryable == false`), retryable refusal with `restart_resend_count >= 3`, auth/model failure, or `ProviderTurnStart` terminal failure via `failStartingRun` (`N-05`) | Set `provider_turn_attempts.status = 'refused'` (when refused), emit `FailureNotice`, release active slot, wake parent cohort if subagent |
| `Running` | `Completed` | Provider terminal `completed` + no unpaired `InterruptRequest` + valid `submit_output` (if schema required) | `CheckpointCapture` (lane `Housekeeping`); update `work_state` (wake parent cohort only when child reaches `ResultAvailable`) |
| `Running` | `Interrupted` | Provider terminal after `InterruptRequest`, interrupt timeout settlement, OR `UsageLimitHint` (sets `threads.usage_limit_resume_at` + arms `DueHint` for a linked continuation run instead of holding active slot; `work_state` stays `Working` while `usage_limit_resume_at IS NOT NULL`) | Cancel queued `ProviderTurnSteer`; emit `InterruptResult`; `CheckpointCapture`; wake parent cohort ONLY if terminal and `usage_limit_resume_at IS NULL` |
| `Running` | `Failed` | Provider terminal error, unrecoverable crash (`process_loss_count > 3`), `ProgressGuard` `Stuck` termination (`failure_code = "stuck"`), or budget latch stop (`stop_reason = "budget_exhausted"`) | Cancel pending runtime requests & steer effects; emit `FailureNotice`; open `Attention.Failed`; wake parent cohort |
| `Running` | `Starting` *(restart)* | Process-loss recovery on active accepted attempt (strong `native_turn_ref` / resumable, `!interrupt_requested`, `process_loss_count <= 3`, within budget) | Cancel prior unsettled `Turns` effects of run; enqueue `ProviderRuntimeContinue` (`Turns`, `dedupe_key = "continue:" + run_id`) |

**Run Invariants:**
1. At most **one** run per thread has `status IN (Starting, Running)` (enforced by partial unique index `ux_runs_active_per_thread`).
2. `finalization` is **single-shot** and emits events in strict protocol order:
   `cascade child stops → handoff/transfer settle → lost tool calls → abandoned provider turn → attempt terminal → interrupt result / stop reason / failure item → run terminal → budget release → provider thread update → CheckpointCapture outbox enqueue → attention rollup`.
3. Queue drain skips `queue_held = 1` runs and waits until the previous completed run clears `awaiting_checkpoint_capture = false` so the next turn's baseline never races the previous turn's checkpoint capture (if `CheckpointCapture` exhausts retries, its atomic terminal failure handler clears `awaiting_checkpoint_capture = 0` so the thread never wedges).
4. Any held run (`queue_held = 1`, whether human-authored OR agent-authored) inserts a durable `thread_holds` row (`holder = 'held_run:<run_id>'`, `hold_class = 'durable'`) and opens an `attention_items` row (`BlockReason.OutcomeUnknown` / `CrashReview`), preventing a held delegated child from dropping to `Idle` or falsely reporting stale `ResultAvailable` (DEF-01).

#### B. `DelegatedTaskStatus` & `CompletionDeliveryState`

| Task Status | Allowed Next | Delivery State Transitions | Invariant |
|---|---|---|---|
| `Pending` | `Running`, `Cancelled`, `Failed` | `Pending` | Created atomically with child `ChildRef` (`Local` thread + run, or `Remote` `remote_children` intent row) or follow-up run on existing finished child thread. |
| `Running` | `WaitingForInput`, `Completed`, `Failed`, `Cancelled` | `Pending` | Child has live/queued work, active holds, armed waits, or active descendants (`work_state != ResultAvailable`). |
| `WaitingForInput` | `Running`, `Cancelled`, `Failed` | `Pending` | Triggered when child has an escalated `UserQuestion` **OR** a pending human `Approval`/`SecretRequest` (`DEF-18 / D21`); cleared on resolution. |
| `Completed` / `Failed` / `Cancelled` | *(terminal)* | `Pending → Claimed → Delivered → Acknowledged`, `Claimed → Pending` (wake retry <= 3), or `→ Disposed` | Task transitions to terminal only when the child thread reaches `WorkState.ResultAvailable` (and any required `HostCheckRun` settles). Terminal status is immutable; `completion_delivery` advances via parent cohort generation CAS (`updateDelegatedCompletionOnly`), gated by `spawn_groups` join status when grouped. |

#### C. `RuntimeRequestStatus` & `AnswerDeliveryState`

| From | To | Guard |
|---|---|---|
| `Pending` | `Answered` (`answer_delivery = Recorded`) | Evaluated first by Policy Engine (`OpenRuntimeRequest`, §9.1); `Command.AnswerRuntimeRequest` always requires `HumanAuthority` (non-human `UserQuestion` answers use `Command.AnswerUserQuestion`), validated against `asking_started_modes` and optional `expected_subject_digest`; `keepRecordedAnswer` prevents overwriting. Live requests enqueue `RuntimeRequestRespond` (`Control`, `admission_class = Interrupt`, Bypass 4 over `ProviderTurnSteer`). |
| `Answered (Recorded)` | `Answered (Delivered)` | Committed when `RuntimeRequestRespond` succeeds (`Control` lane). |
| `Answered (Recorded)` | `Answered (Undeliverable)` | Startup recovery or terminal `RuntimeRequestRespond` failure (`DEF-09`, `N-07`): in **one atomic TX**, for `UserQuestion` marks `answer_delivery = 'undeliverable'` and enqueues the recorded answer as the thread's next queued `Message` (no Rank-1 card — nothing left for the human to do); for `Approval` / `Elicitation` / `SecretRequest` marks `answer_delivery = 'undeliverable'` and opens a Rank-1 `Attention` card (`BlockReason.AnswerUndelivered`). |
| `Pending` | `Pending` *(mode downgrade)* | Startup recovery keeps pending `UserQuestion` rows open with `response_mode = Message` so the user's answer is not lost across restart. |
| `Pending` | `Cancelled` | Run finalized/interrupted/deleted (`guardPendingRequestCancellations` skips already-answered rows). |
| `Pending` | `Expired` | Provider cancelled request, policy timeout (`OnTimeout.Deny \| PauseThread \| CancelRun`, NEVER `Allow`; `F-13`), or startup recovery expired ephemeral `Approval`/`Elicitation`/`SecretRequest`. |

#### D. `EffectStatus`

| From | To | Guard |
|---|---|---|
| `Pending` | `Running` | Claim selects from `effect_runnable_heads` per `admission_class` in reserve order (`interrupt` before `other` on `Control`; `foreground` before `delegate` on `Turns` with keyset-paged quota filtering; `deleted_thread_cleanup = 0` before `1` on `Housekeeping`), **increments `attempt_count += 1` inside the claim TX** (DEF-16), stamps `claim_token`, and refreshes runnable heads. |
| `Running` | `Completed` | Worker settles via `SettleEffect` (verifying row not cancelled; retrying settlement on transient `Busy`/`Full`; returning `woken_lanes`). |
| `Running` | `Pending` | Retryable error with `attempt_count < max_attempts` (backed off via `schedule`), OR startup `reconcileAfterProcessLoss` on `REPLAY_SAFE` effect with `attempt_count < max_attempts` (clean shutdown refunds the claimed attempt). |
| `Running` | `Failed` | Non-retryable error, undecodable row (`failure_class = 'undecodable'`), `attempt_count >= max_attempts` (`transient_exhausted` or `crash_loop` on process loss). Atomically executes the effect kind's terminal failure settlement (§5.4). Retained until human `RedriveEffect` or `DismissEffect`. |
| `Failed` | `Pending` *(Redrive)* | Human-only `RedriveEffect` (`HumanAuthority`): **REPLAY_SAFE kinds only**, assigns fresh `seq_order`, resets `attempt_count = 0`, increments `redrive_count`, refuses with `Conflict` if an unsettled row holds the same `dedupe_key`. |
| `Pending` / `Running` | `Cancelled` | Explicit `cancelUnsettled` inside command TX (excluding `ObligationUndo`), OR startup `reconcileAfterProcessLoss` cancelling both `pending` and `running` of the 7 `PROCESS_BOUND` rows. |

### 3.4 Versioned Core Event Catalogue (I-16 Contract; DEF-18 / D16)

Every event appended to `orchestration_events` carries a canonical dotted `event_type`, `schema_v: u32` (starting at `1`), `actor_kind`, `actor_id`, and optional `cause_event_id`. Extensions subscribe via `EventsSince(cursor)` against these stable names (ignoring unrecognized future event types):

| Family | Canonical `event_type` (`schema_v = 1`) | Emitted When |
|---|---|---|
| **Projects & Threads** | `project.created`, `thread.created`, `thread.meta_updated`, `thread.forked`, `thread.merged_back`, `thread.settled`, `thread.archived`, `thread.deleting`, `thread.deleted`, `thread.seen_updated` | Project/thread lifecycle, fork creation, merge-back, seen watermark update |
| **Runs & Queue** | `run.queued`, `run.edited`, `run.moved`, `run.held`, `run.released`, `run.started`, `run.prompt_dispatched`, `run.prompt_accepted`, `run.steered`, `run.interrupt_requested`, `run.completed`, `run.interrupted`, `run.failed`, `run.cancelled`, `run.rolled_back` | Full run lifecycle, dispatch barrier, steer/interrupt, terminal outcomes |
| **Delegation & Joins** | `task.delegated`, `task.outcome_reported`, `task.progress_reported`, `task.cohort_claimed`, `task.cohort_delivered`, `task.acknowledged`, `task.cancelled`, `spawn_group.opened`, `spawn_group.sealed`, `spawn_group.resolved` | Subagent spawn/follow-up, explicit outcome, cohort delivery, join resolution |
| **Holds, Waits & Gates** | `thread_hold.added`, `thread_hold.released`, `wait.armed`, `wait.fired`, `wait.timed_out`, `wait.cancelled`, `signal.delivered`, `timer.fired`, `decision_gate.opened`, `decision_gate.resolved` | Thread holds, durable waits/signals, `due_timers` fires (`TimerFired`), decision gates |
| **Attention & Policy** | `attention.opened`, `attention.snoozed`, `attention.resolved`, `request.opened`, `request.answered`, `request.delivered`, `request.undeliverable`, `request.expired`, `policy.decided`, `check.recorded`, `review_gate.updated` | Durable inbox, approvals/questions, fail-closed policy audit, evidence gates |
| **Budgets & Safety** | `budget.created`, `budget.threshold_crossed`, `budget.latched`, `budget.adjusted`, `progress_guard.nudged`, `progress_guard.stuck`, `automation.paused`, `automation.resumed` | Budget 80%/95%/100% ladder, loop detector, global kill-switch |
| **Context & Artifacts** | `artifact.published`, `artifact.retired`, `artifact.promoted`, `transfer.opened`, `transfer.delivering`, `transfer.uncertain`, `transfer.consumed`, `compaction.started`, `compaction.applied`, `compaction.invalidated` | Scoped blackboard, transfers, 3-tier compaction |
| **Workspaces & Outbox** | `workspace.preparing`, `workspace.ready`, `workspace.remove_refused`, `workspace.removed`, `obligation.intended`, `obligation.held`, `obligation.undone`, `obligation.stuck`, `checkpoint.captured`, `effect.failed`, `effect.redriven`, `effect.dismissed` | Isolation lifecycle, saga ledger, checkpoints, dead-letter triage |
| **Federation** | `remote_child.intent`, `remote_child.sent`, `remote_child.accepted`, `remote_child.observed`, `remote_child.stop_owed`, `remote_child.stop_confirmed`, `peer.identity_conflict` | Single-home remote supervision lifecycle (I-13) |

---

## 4. Durable Persistence & `bsqlite` Schema

### 4.1 Verified `bsqlite` Compliance Rules

Every DDL statement, PRAGMA, and SQL query in `orch.store` is audited strictly against `pkg/vendor/bsqlite` (`bsqlite` pure-Blood SQLite 3 engine, verified directly on disk and in R24/R25 probes):

| Forbidden / Caveat in `bsqlite` | Required `orch.store` Design |
|---|---|
| Expression indexes (`CREATE INDEX ... ON t(json_extract(payload, '$.x'))`) | Promote every hot indexed attribute to a real typed column placed **before** `payload_json` (indexed virtual/stored generated columns are supported by `bsqlite` for optional metadata; keep real columns on hot claim paths). |
| `WITH RECURSIVE`, `WITH` on DML, `FULL JOIN`, `UPDATE ... FROM`, `DELETE ... LIMIT`, or correlated `NOT EXISTS` (`bsqlite/README.md:48`, R24 §1.3) | Store `root_thread_id` and `delegation_depth` denormalized on `threads`; perform tree walks via bounded iterative queries in Blood. Use `LEFT JOIN ... IS NULL` anti-joins (verified in R22/R24) and maintain `effect_runnable_heads` inside `StoreWriter`. |
| Unnamed `CHECK` constraints cannot be dropped in place (`bsqlite/schema/alter.blood`, R25) | **Name EVERY `CHECK` constraint in v1 (`CONSTRAINT ck_<table>_<col> CHECK (...)`)** so future enum widening uses two `ALTER TABLE`s without rebuilding referenced tables (verified in R25 prototype). |
| SQLite `TRIGGER`s (any trigger restricts `ALTER TABLE` to `ADD COLUMN` only) | **Zero triggers** in the entire schema (Appendix A #1). Funnel 100% of projection mutations through one module (`orch.store.projections`) inside the single-writer transaction, verified by a rebuild-and-compare test. |
| FTS5 `UNINDEXED` (`fts5/fts5.blood:717`), `OR`/`NOT`/`NEAR`, `ORDER BY rank`, `snippet()`, `highlight()`, `MATCH` on a table **alias**, contentless `UPDATE`/`INSERT OR REPLACE` (R24 §1.3) | Pair `thread_search_docs (doc_id INTEGER PRIMARY KEY, thread_id TEXT NOT NULL UNIQUE)` with contentless FTS5 `thread_search_fts(title_norm, summary_norm, cjk_bigrams, content='', contentless_delete=1, tokenize='porter unicode61 remove_diacritics 2')`. Always write `DELETE` then `INSERT` in one TX; query with **`thread_search_fts MATCH ?`** (table name, never alias!), rank with **`ORDER BY bm25(thread_search_fts, 5.0, 1.0, 1.0)`**, emulate OR via `UNION`, and build snippets in Blood. |
| Partial-index `ORDER BY ... LIMIT` does not trim (`bsqlite/query/index/access.blood:257`, `MAX_INDEX_IDS = 1_048_576`) | Use **non-partial** covering indexes for bounded `ORDER BY ... LIMIT` hot paths (`idx_effect_runnable_heads_claim`, `idx_runs_queued_by_thread_lane`, `idx_attention_inbox`, `idx_waits_due`, `idx_due_timers_due`), and pair partial indexes with **explicit `INDEXED BY <idx_name>`** AND syntactically implied top-level `WHERE` conjuncts. |
| `PRAGMA auto_vacuum = INCREMENTAL`, `temp_store = MEMORY`, `wal_checkpoint(NOOP)`, `VACUUM INTO`, `ANALYZE`, `EXPLAIN`, `ATTACH`, `PRAGMA data_version` | Open with `journal_mode = WAL`, `foreign_keys = ON`, **`synchronous = FULL`** (for all acknowledged durable mutations; downgraded to `NORMAL` strictly for high-frequency streaming text chunk batches, R24 P3), `wal_autocheckpoint = 0`, `busy_timeout = 5000`, **`cache_size = -4096` (writer, 4 MiB) / `-2048` (each reader, 2 MiB)** so 1 RW + 4 RO stays `< 25 MB` RSS (R24 §1.5; `-16384` blew RSS to 96 MB!). |
| SQL `'now'` / `julianday(ISO)` (stopped SQL clock frozen at `2026-12-15T16:00:00Z`) | Bind explicit epoch-ms `i64` timestamps (`EpochMs.ms`) as `?` parameters on every write/query. Call `db.set_clock_wall_ns(now_ns)` before any statement invoking SQL date/time functions. |
| `bsqlite` default `wal_autocheckpoint = 1000` runs inside `COMMIT`, and hard WAL cap `MAX_WAL_PAGES = 262_144` (`Error.ResourceLimit`) | Set `PRAGMA wal_autocheckpoint = 0` on RW open. Run unified housekeeping checkpoints (`PASSIVE` every 256 commits / `>= 4_096` frames / 30 s idle; `FULL` + `TRUNCATE` backstop at `>= 65_536` frames). Bound every read TX (`<= 50 ms`). |
| `synchronous = NORMAL` power-loss durability window (R24 measured **25/32** power-cut seeds losing acknowledged commits vs **0/32** for `FULL`) | Keep **`PRAGMA synchronous = FULL`** as the default for every acknowledged commit (`CommitCommand`, `RecordPromptDispatched`, `ClaimEffects`, `SettleEffect`, cohorts, budgets, waits, obligations); toggle `PRAGMA synchronous = NORMAL` strictly around `CommitProviderBatch` pure text-delta chunk flushes (never for `AllocateAttempt`, `RecordPromptAccepted`, `OpenRuntimeRequest`, or `FinalizeRun`). |
| Unbounded hash maps / HashDoS on SQLite `GROUP BY`/`DISTINCT`/`IN` | Host injects `std.crypto.SipKey` into `bsqlite.Database.open_writer_with_key(path, scratch, key)` and `Database.open_with_key(path, key)`. |
| `Database.query` rejects every write including `RETURNING`; leaking linear `Statement` (R24 §1.3) | Always use `bsqlite.Database.exec_params`, `returning_params` (`database.blood:464`), and `transaction_immediate` (`database.blood:519`), which drain to `Step.Done`, call `finish_on_owner`, and roll back on failure automatically. |

**Verified `bsqlite` Limits Respected by Design:**
- Max 64 named `SAVEPOINT`s per transaction (`ProviderCommitBatch` uses a single rolling savepoint name).
- Max 32,766 bound parameters per statement (`IN (?, ...)` queries chunked at `<= 500` params).
- Max 64 MiB single column value / 128 MiB retained query result / 2,000 FTS segments (persisted JSON payloads capped well below 4 MiB; bodies `> 256 KiB` spill to content-addressed files via `artifact_blobs.storage = 'file'`).

### 4.2 Complete Normalized `bsqlite` Schema (Migration v1 — 100% Named `CHECK` Constraints)

**Schema Layout Rules:**
1. Every indexed and frequently filtered column precedes large `*_json` / `text` blobs.
2. **Rowid tables for wide rows** (`threads`, `runs`, `turn_items`, `delegated_tasks`, `runtime_requests`, `context_transfers`, `orchestration_events`, `effect_outbox`, `attention_items`, `obligations`, `durable_waits`, `artifacts`, `artifact_versions`, `remote_children`); **`WITHOUT ROWID`** strictly for narrow lookup/KV/chunk/join-pin tables (`orch_meta`, `command_receipts`, `turn_item_chunks`, `effect_runnable_heads`, `thread_holds`, `thread_history_members`, `artifact_pins`, `board_cursors`, `thread_context_state`, `resource_leases`, `budget_scopes`).
3. **`PRAGMA foreign_keys = ON`** backed by real `REFERENCES` constraints (except `budget_scopes`, `remote_children`, `approval_decisions`, and `delegated_tasks.child_thread_id` where rows intentionally outlive or purge independently of `DeletedThreadPurge`).
4. **Closed vs Open `CHECK` discipline (§3.1):** every closed state-machine `CHECK` carries an explicit **`CONSTRAINT ck_<table>_<col>`** name so future widening uses `ALTER TABLE DROP CONSTRAINT` / `ADD CONSTRAINT` without table rebuilds (R25 verified).

```sql
-- ============================================================================
-- 1. Metadata, Maintenance State & Per-Process Event Log Runs (DEF-10 / R21 G1)
-- ============================================================================
CREATE TABLE orch_meta (
    key        TEXT PRIMARY KEY NOT NULL,
    value_int  INTEGER,
    value_text TEXT,
    updated_at INTEGER NOT NULL
) STRICT, WITHOUT ROWID;

-- Canonical keys:
--   'schema_version'            -> value_int = 1
--   'min_reader_version'        -> value_int = 1 (allows safe downgrade across additive migrations; R03)
--   'event_log_pruned_through'  -> value_int = highest deleted sequence (0 initially)
--   'next_effect_seq_order'     -> value_int = monotonic outbox seq_order counter
--   'last_clean_shutdown_at'    -> value_int = epoch_ms (NULL while process alive; set on clean shutdown)
--   'wal_last_checkpoint_at'    -> value_int = epoch_ms
--   'automation_paused'         -> value_int = 0 | 1 (durable global kill-switch; checked before recovery; I-14)
--   'automation_epoch'          -> value_int = monotonic counter bumped on every pause/resume

-- One row inserted on every process start; detects backup restore / history divergence (R21 G1).
CREATE TABLE event_log_runs (
    ordinal       INTEGER PRIMARY KEY,
    log_run_id    TEXT NOT NULL UNIQUE,
    started_after INTEGER NOT NULL
) STRICT;

-- ============================================================================
-- 2. Command Receipts (Idempotency Gate; retained for lifetime of thread; NULL thread_id for remote intake)
-- ============================================================================
CREATE TABLE command_receipts (
    command_id      TEXT PRIMARY KEY NOT NULL,
    command_type    TEXT NOT NULL,
    thread_id       TEXT,
    actor_kind      TEXT NOT NULL,
    actor_id        TEXT NOT NULL,
    payload_hash    TEXT NOT NULL,
    status          TEXT NOT NULL CONSTRAINT ck_receipts_status CHECK (status IN ('accepted', 'rejected')),
    result_sequence INTEGER NOT NULL,
    error_code      TEXT,
    created_at      INTEGER NOT NULL,
    result_json     TEXT
) STRICT, WITHOUT ROWID;

CREATE INDEX idx_command_receipts_thread
    ON command_receipts (thread_id, command_id)
    WHERE thread_id IS NOT NULL;

-- ============================================================================
-- 3. Bounded Domain Event Log (Actor + Causation Audit Columns; R25 C6)
-- ============================================================================
CREATE TABLE orchestration_events (
    sequence       INTEGER PRIMARY KEY AUTOINCREMENT,
    event_id       TEXT NOT NULL UNIQUE,
    event_type     TEXT NOT NULL,         -- open versioned catalogue (§3.4)
    schema_v       INTEGER NOT NULL DEFAULT 1,
    actor_kind     TEXT NOT NULL,
    actor_id       TEXT NOT NULL,
    cause_event_id TEXT,
    thread_id      TEXT,
    project_id     TEXT,
    run_id         TEXT,
    command_id     TEXT,
    occurred_at    INTEGER NOT NULL,
    payload_json   TEXT NOT NULL
) STRICT;

CREATE INDEX idx_events_thread_seq
    ON orchestration_events (thread_id, sequence)
    WHERE thread_id IS NOT NULL;

CREATE INDEX idx_events_project_seq
    ON orchestration_events (project_id, sequence)
    WHERE project_id IS NOT NULL;

-- ============================================================================
-- 4. Authoritative Projections: Projects & Threads
-- ============================================================================
CREATE TABLE projects (
    project_id    TEXT PRIMARY KEY NOT NULL,
    root_path     TEXT NOT NULL,
    display_name  TEXT NOT NULL,
    identity_hash TEXT,
    last_sequence INTEGER NOT NULL,
    created_at    INTEGER NOT NULL,
    updated_at    INTEGER NOT NULL,
    metadata_json TEXT NOT NULL
) STRICT;

CREATE TABLE threads (
    thread_id                 TEXT PRIMARY KEY NOT NULL,
    project_id                TEXT NOT NULL REFERENCES projects(project_id),
    kind                      TEXT NOT NULL CONSTRAINT ck_threads_kind CHECK (kind IN ('root', 'subagent', 'forked')),
    status                    TEXT NOT NULL CONSTRAINT ck_threads_status CHECK (status IN ('active', 'settled', 'archived', 'deleting', 'deleted')),
    -- `Forked` threads ALWAYS set `parent_thread_id = NULL` (fork lineage lives in `thread_history_members.source_thread_id`; F-09).
    parent_thread_id          TEXT REFERENCES threads(thread_id),
    parent_run_id             TEXT,
    root_thread_id            TEXT NOT NULL,
    delegation_depth          INTEGER NOT NULL CONSTRAINT ck_threads_depth CHECK (delegation_depth >= 0),
    active_run_id             TEXT,
    active_provider_thread_id TEXT,
    driver_kind               TEXT NOT NULL,
    provider_instance_id      TEXT NOT NULL,
    model                     TEXT NOT NULL,
    runtime_mode              TEXT NOT NULL CONSTRAINT ck_threads_rt_mode CHECK (runtime_mode IN ('approval-required', 'auto-accept-edits', 'auto', 'full-access')),
    interaction_mode          TEXT NOT NULL CONSTRAINT ck_threads_ix_mode CHECK (interaction_mode IN ('plan', 'default')),
    runtime_mode_ceiling      TEXT CONSTRAINT ck_threads_rt_ceil CHECK (runtime_mode_ceiling IS NULL OR runtime_mode_ceiling IN ('approval-required', 'auto-accept-edits', 'auto', 'full-access')),
    interaction_mode_ceiling  TEXT CONSTRAINT ck_threads_ix_ceil CHECK (interaction_mode_ceiling IS NULL OR interaction_mode_ceiling IN ('plan', 'default')),
    native_ref_strength       TEXT NOT NULL CONSTRAINT ck_threads_ref_str CHECK (native_ref_strength IN ('none', 'weak', 'strong')),
    work_state                TEXT NOT NULL CONSTRAINT ck_threads_work_state CHECK (work_state IN ('idle', 'working', 'waiting_for_children', 'result_available')),
    stop_requested            INTEGER NOT NULL DEFAULT 0 CONSTRAINT ck_threads_stop_req CHECK (stop_requested IN (0, 1)),
    stop_epoch                INTEGER NOT NULL DEFAULT 0,
    stop_seq                  INTEGER NOT NULL DEFAULT 0,
    usage_limit_resume_at     INTEGER,
    usage_limit_source_run_id TEXT,
    usage_limit_chain_count   INTEGER NOT NULL DEFAULT 0,
    latest_turn_ordinal       INTEGER NOT NULL DEFAULT 0,
    compacted_through_run_id  TEXT,
    seen_sequence             INTEGER NOT NULL DEFAULT 0,
    origin_host_id            TEXT NOT NULL,
    queue_paused              INTEGER NOT NULL DEFAULT 0 CONSTRAINT ck_threads_q_paused CHECK (queue_paused IN (0, 1)),
    progress_revision         INTEGER NOT NULL DEFAULT 0,
    progress_phase            TEXT,
    progress_text             TEXT,
    last_sequence             INTEGER NOT NULL,
    created_at                INTEGER NOT NULL,
    updated_at                INTEGER NOT NULL,
    deleted_at                INTEGER,
    -- Variable-length / larger columns placed AFTER indexed columns:
    title                     TEXT,
    workspace_root            TEXT NOT NULL,
    isolation_ref             TEXT,
    continuation_key          TEXT,
    model_options_json        TEXT NOT NULL,
    payload_json              TEXT NOT NULL
) STRICT;

CREATE INDEX idx_threads_project_status_updated
    ON threads (project_id, status, updated_at DESC, thread_id);

CREATE INDEX idx_threads_parent
    ON threads (parent_thread_id, status)
    WHERE parent_thread_id IS NOT NULL;

CREATE INDEX idx_threads_root
    ON threads (root_thread_id, delegation_depth, thread_id);

CREATE INDEX idx_threads_active_run
    ON threads (active_run_id)
    WHERE active_run_id IS NOT NULL;

CREATE INDEX idx_threads_usage_limit_due
    ON threads (usage_limit_resume_at, thread_id)
    WHERE usage_limit_resume_at IS NOT NULL AND status = 'active';

-- ============================================================================
-- 5. Runs (Execution Units + 3-Lane Sparse Queue + Captured Enqueue Modes)
-- ============================================================================
CREATE TABLE runs (
    run_id                             TEXT PRIMARY KEY NOT NULL,
    thread_id                          TEXT NOT NULL REFERENCES threads(thread_id),
    ordinal                            INTEGER NOT NULL,
    status                             TEXT NOT NULL CONSTRAINT ck_runs_status CHECK (status IN (
                                           'queued', 'starting', 'running',
                                           'completed', 'interrupted', 'failed', 'cancelled'
                                       )),
    queue_lane                         TEXT NOT NULL CONSTRAINT ck_runs_lane CHECK (queue_lane IN ('completion', 'notification', 'message')),
    queue_position                     INTEGER NOT NULL,
    queue_held                         INTEGER NOT NULL DEFAULT 0 CONSTRAINT ck_runs_held CHECK (queue_held IN (0, 1)),
    hold_reason                        TEXT CONSTRAINT ck_runs_hold_reason CHECK (hold_reason IS NULL OR hold_reason IN (
                                           'outcome_unknown', 'crash_review', 'user_editing',
                                           'user_paused', 'prior_failure', 'invalid_selection'
                                       )),
    user_authored                      INTEGER NOT NULL DEFAULT 0 CONSTRAINT ck_runs_user_auth CHECK (user_authored IN (0, 1)),
    delegated_task_id                  TEXT,
    usage_limit_continuation_of_run_id TEXT,
    edit_lease_until                   INTEGER,
    rolled_back_at                     INTEGER,
    requested_at                       INTEGER NOT NULL,
    started_at                         INTEGER,
    ended_at                           INTEGER,
    active_attempt_id                  TEXT,
    interrupt_requested                INTEGER NOT NULL DEFAULT 0 CONSTRAINT ck_runs_int_req CHECK (interrupt_requested IN (0, 1)),
    interrupt_request_item_id          TEXT,
    process_loss_count                 INTEGER NOT NULL DEFAULT 0,
    restart_resend_count               INTEGER NOT NULL DEFAULT 0,
    has_unclaimed_shutdown_resend      INTEGER NOT NULL DEFAULT 0 CONSTRAINT ck_runs_shut_resend CHECK (has_unclaimed_shutdown_resend IN (0, 1)),
    created_at_stop_epoch              INTEGER NOT NULL DEFAULT 0,
    created_at_stop_seq                INTEGER NOT NULL DEFAULT 0,
    awaiting_checkpoint_capture        INTEGER NOT NULL DEFAULT 0 CONSTRAINT ck_runs_await_cp CHECK (awaiting_checkpoint_capture IN (0, 1)),
    last_sequence                      INTEGER NOT NULL,
    -- Variable-length / payload columns after hot columns:
    requested_modes_json               TEXT,
    requested_model_json               TEXT,
    started_modes_json                 TEXT,
    capability_json                    TEXT,
    output_schema_json                 TEXT,
    submitted_output_json              TEXT,
    completion_cohort_json             TEXT,
    stop_reason                        TEXT,
    failure_code                       TEXT,
    failure_message                    TEXT,
    payload_json                       TEXT NOT NULL
) STRICT;

CREATE UNIQUE INDEX ux_runs_active_per_thread
    ON runs (thread_id)
    WHERE status IN ('starting', 'running');

CREATE UNIQUE INDEX ux_runs_thread_ordinal
    ON runs (thread_id, ordinal);

CREATE INDEX idx_runs_queued_by_thread_lane
    ON runs (thread_id, status, queue_held, queue_lane, queue_position, requested_at, run_id);

-- ============================================================================
-- 6. Provider Threads, Turn Attempts & Read-Only Native Child Mirror
-- ============================================================================
CREATE TABLE provider_threads (
    provider_thread_id   TEXT PRIMARY KEY NOT NULL,
    thread_id            TEXT NOT NULL REFERENCES threads(thread_id),
    driver_kind          TEXT NOT NULL,
    provider_instance_id TEXT NOT NULL,
    native_thread_ref    TEXT,
    native_ref_strength  TEXT NOT NULL CONSTRAINT ck_pthreads_ref_str CHECK (native_ref_strength IN ('none', 'weak', 'strong')),
    is_active_owner      INTEGER NOT NULL CONSTRAINT ck_pthreads_owner CHECK (is_active_owner IN (0, 1)),
    generation           INTEGER NOT NULL,
    created_at           INTEGER NOT NULL,
    updated_at           INTEGER NOT NULL,
    closed_at            INTEGER,
    payload_json         TEXT NOT NULL
) STRICT;

CREATE UNIQUE INDEX ux_provider_threads_active_owner
    ON provider_threads (thread_id)
    WHERE is_active_owner = 1;

CREATE TABLE provider_turn_attempts (
    attempt_id            TEXT PRIMARY KEY NOT NULL,
    run_id                TEXT NOT NULL REFERENCES runs(run_id),
    thread_id             TEXT NOT NULL REFERENCES threads(thread_id),
    attempt_ordinal       INTEGER NOT NULL,
    provider_thread_id    TEXT NOT NULL REFERENCES provider_threads(provider_thread_id),
    provider_instance_id  TEXT NOT NULL,
    model                 TEXT NOT NULL,
    provider_turn_id      TEXT,
    status                TEXT NOT NULL CONSTRAINT ck_attempts_status CHECK (status IN (
                              'starting', 'running', 'completed', 'interrupted', 'failed', 'abandoned', 'refused'
                          )),
    liveness              TEXT NOT NULL DEFAULT 'live' CONSTRAINT ck_attempts_liveness CHECK (liveness IN (
                              'live', 'exited', 'unverifiable'
                          )),
    prompt_dispatched_at  INTEGER,
    prompt_accepted       INTEGER NOT NULL DEFAULT 0 CONSTRAINT ck_attempts_accepted CHECK (prompt_accepted IN (0, 1)),
    started_at            INTEGER NOT NULL,
    ended_at              INTEGER,
    input_tokens          INTEGER,
    output_tokens         INTEGER,
    cached_input_tokens   INTEGER,
    cache_write_tokens    INTEGER,
    reasoning_tokens      INTEGER,
    context_window_tokens INTEGER,
    context_used_tokens   INTEGER,
    charged_tokens        INTEGER NOT NULL DEFAULT 0,
    charged_microusd      INTEGER NOT NULL DEFAULT 0,
    native_turn_ref       TEXT,
    payload_json          TEXT NOT NULL
) STRICT;

CREATE UNIQUE INDEX ux_attempts_run_ordinal
    ON provider_turn_attempts (run_id, attempt_ordinal);

CREATE INDEX idx_attempts_thread_status
    ON provider_turn_attempts (thread_id, status, started_at);

-- Read-only mirror of provider-native subagents (`r13` P3, `r15` P4). Never counted twice in root cost.
CREATE TABLE native_child_runs (
    attempt_id        TEXT NOT NULL REFERENCES provider_turn_attempts(attempt_id),
    native_id         TEXT NOT NULL,
    thread_id         TEXT NOT NULL REFERENCES threads(thread_id),
    parent_native_id  TEXT,
    state             TEXT NOT NULL CONSTRAINT ck_native_child_state CHECK (state IN (
                          'running', 'requires_action', 'idle', 'completed', 'failed', 'cancelled', 'unknown'
                      )),
    holds_completion  INTEGER NOT NULL DEFAULT 0 CONSTRAINT ck_native_child_holds CHECK (holds_completion IN (0, 1)),
    can_cancel        INTEGER NOT NULL DEFAULT 0 CONSTRAINT ck_native_child_cancel CHECK (can_cancel IN (0, 1)),
    tokens_used       INTEGER,
    updated_at        INTEGER NOT NULL,
    title             TEXT,
    workspace_root    TEXT,
    error_message     TEXT,
    PRIMARY KEY (attempt_id, native_id)
) STRICT, WITHOUT ROWID;

-- ============================================================================
-- 7. Turn Items, Append-Only Chunks & FK-Pinned Fork Membership (I-15)
-- ============================================================================
CREATE TABLE turn_items (
    item_id           TEXT PRIMARY KEY NOT NULL,
    thread_id         TEXT NOT NULL REFERENCES threads(thread_id),
    run_id            TEXT NOT NULL REFERENCES runs(run_id),
    attempt_id        TEXT,
    ordinal           INTEGER NOT NULL,
    kind              TEXT NOT NULL,   -- open enum
    status            TEXT NOT NULL,   -- open enum
    source_message_id TEXT,
    call_id           TEXT,
    created_at        INTEGER NOT NULL,
    updated_at        INTEGER NOT NULL,
    text_body         TEXT,
    payload_json      TEXT NOT NULL
) STRICT;

CREATE TABLE turn_item_chunks (
    item_id       TEXT NOT NULL REFERENCES turn_items(item_id),
    chunk_ordinal INTEGER NOT NULL,
    text_chunk    TEXT NOT NULL,
    PRIMARY KEY (item_id, chunk_ordinal)
) STRICT, WITHOUT ROWID;

CREATE UNIQUE INDEX ux_turn_items_thread_ordinal
    ON turn_items (thread_id, ordinal);

CREATE INDEX idx_turn_items_run_ordinal
    ON turn_items (run_id, ordinal);

CREATE INDEX idx_turn_items_call_id
    ON turn_items (thread_id, call_id)
    WHERE call_id IS NOT NULL;

-- Replaces unindexed `fork_run_ids_json`: FK on `run_id` prevents `PurgeDeletedThread` from destroying fork history (R22 P2).
CREATE TABLE thread_history_members (
    thread_id        TEXT NOT NULL REFERENCES threads(thread_id),
    position         INTEGER NOT NULL CONSTRAINT ck_history_pos CHECK (position >= 0),
    run_id           TEXT NOT NULL REFERENCES runs(run_id),
    source_thread_id TEXT NOT NULL,
    max_item_ordinal INTEGER,
    PRIMARY KEY (thread_id, position)
) STRICT, WITHOUT ROWID;

CREATE UNIQUE INDEX ux_history_members_run
    ON thread_history_members (run_id, thread_id);

-- ============================================================================
-- 8. Delegated Tasks, Join Groups, Thread Holds, Waits, Gates & Generic Timers
-- ============================================================================
CREATE TABLE spawn_groups (
    spawn_group_id   TEXT PRIMARY KEY NOT NULL,
    parent_thread_id TEXT NOT NULL REFERENCES threads(thread_id),
    parent_run_id    TEXT NOT NULL REFERENCES runs(run_id),
    join_kind        TEXT NOT NULL CONSTRAINT ck_spawn_groups_join CHECK (join_kind IN ('each', 'all', 'any', 'quorum')),
    join_need        INTEGER NOT NULL DEFAULT 1 CONSTRAINT ck_spawn_groups_need CHECK (join_need >= 1),
    sealed_total     INTEGER,          -- NULL until explicitly sealed or parent run ends
    cancel_losers    INTEGER NOT NULL DEFAULT 0 CONSTRAINT ck_spawn_groups_losers CHECK (cancel_losers IN (0, 1)),
    status           TEXT NOT NULL CONSTRAINT ck_spawn_groups_status CHECK (status IN ('open', 'satisfied', 'unsatisfiable', 'expired', 'stopped')),
    deadline_at      INTEGER NOT NULL, -- mandatory deadline: no join hangs forever
    created_at       INTEGER NOT NULL,
    updated_at       INTEGER NOT NULL
) STRICT;

CREATE INDEX idx_spawn_groups_parent_run
    ON spawn_groups (parent_run_id, status, spawn_group_id);

CREATE INDEX idx_spawn_groups_due
    ON spawn_groups (status, deadline_at, spawn_group_id);

CREATE TABLE delegated_tasks (
    task_id                TEXT PRIMARY KEY NOT NULL,
    parent_thread_id       TEXT NOT NULL REFERENCES threads(thread_id),
    parent_run_id          TEXT NOT NULL REFERENCES runs(run_id),
    -- Exactly one of `child_thread_id` (Local) or `child_environment_id` (Remote) is non-null (I-13, R21 P2).
    -- No FK on `child_thread_id`: immutable historical ID so bottom-up subtree purge never deadlocks (F-09).
    child_thread_id        TEXT,
    child_environment_id   TEXT,
    child_run_id           TEXT,
    spawn_group_id         TEXT REFERENCES spawn_groups(spawn_group_id),
    start_after_group_id   TEXT REFERENCES spawn_groups(spawn_group_id),
    client_request_id      TEXT,
    role_id                TEXT NOT NULL,
    mode                   TEXT NOT NULL CONSTRAINT ck_tasks_mode CHECK (mode IN ('async', 'wait', 'handoff')),
    completion_wake        TEXT NOT NULL CONSTRAINT ck_tasks_wake CHECK (completion_wake IN ('settled_only', 'always', 'on_join', 'attention_only', 'board_only')),
    keep_open_on_stop      INTEGER NOT NULL DEFAULT 0 CONSTRAINT ck_tasks_keep_open CHECK (keep_open_on_stop IN (0, 1)),
    status                 TEXT NOT NULL CONSTRAINT ck_tasks_status CHECK (status IN (
                               'pending', 'running', 'waiting_for_input', 'completed', 'failed', 'cancelled'
                           )),
    completion_delivery    TEXT NOT NULL CONSTRAINT ck_tasks_delivery CHECK (completion_delivery IN (
                               'pending', 'claimed', 'delivered', 'acknowledged', 'disposed'
                           )),
    delivery_generation    INTEGER,
    delivery_retry_count   INTEGER NOT NULL DEFAULT 0,
    created_at             INTEGER NOT NULL,
    updated_at             INTEGER NOT NULL,
    ended_at               INTEGER,
    outcome_json           TEXT,
    result_summary         TEXT,
    structured_output_json TEXT,
    error_message          TEXT,
    payload_json           TEXT NOT NULL,
    CONSTRAINT ck_tasks_child_ref CHECK ((child_thread_id IS NOT NULL) <> (child_environment_id IS NOT NULL))
) STRICT;

CREATE INDEX idx_delegated_child_thread
    ON delegated_tasks (child_thread_id, created_at, task_id)
    WHERE child_thread_id IS NOT NULL;

CREATE INDEX idx_delegated_parent_run
    ON delegated_tasks (parent_run_id, status, completion_delivery, task_id);

CREATE INDEX idx_delegated_parent_thread_live
    ON delegated_tasks (parent_thread_id, status, task_id)
    WHERE status IN ('pending', 'running', 'waiting_for_input');

CREATE INDEX idx_delegated_spawn_group
    ON delegated_tasks (spawn_group_id, task_id)
    WHERE spawn_group_id IS NOT NULL;

CREATE INDEX idx_delegated_start_after
    ON delegated_tasks (start_after_group_id, task_id)
    WHERE start_after_group_id IS NOT NULL;

-- Generic completion holds: fixes DEF-01 (`held_run:<id>`), DEF-04 (`native:<attempt>`), and I-16 extension plans (`plan:<id>`).
CREATE TABLE thread_holds (
    thread_id   TEXT NOT NULL REFERENCES threads(thread_id),
    holder      TEXT NOT NULL,
    hold_class  TEXT NOT NULL CONSTRAINT ck_holds_class CHECK (hold_class IN ('process_bound', 'durable')),
    run_id      TEXT,
    stop_seq    INTEGER NOT NULL,
    expires_at  INTEGER,
    created_at  INTEGER NOT NULL,
    PRIMARY KEY (thread_id, holder)
) STRICT, WITHOUT ROWID;

CREATE INDEX idx_thread_holds_expires
    ON thread_holds (expires_at, thread_id)
    WHERE expires_at IS NOT NULL;

-- Durable model-free waits & early-arrival signals (R16 P2, R08 P2).
CREATE TABLE durable_waits (
    wait_id             TEXT PRIMARY KEY NOT NULL,
    thread_id           TEXT NOT NULL REFERENCES threads(thread_id),
    creator_run_id      TEXT NOT NULL REFERENCES runs(run_id),
    kind                TEXT NOT NULL CONSTRAINT ck_waits_kind CHECK (kind IN ('timer', 'signal', 'join')),
    state               TEXT NOT NULL CONSTRAINT ck_waits_state CHECK (state IN ('armed', 'fired', 'timed_out', 'cancelled')),
    due_at              INTEGER NOT NULL,
    created_at_stop_seq INTEGER NOT NULL,
    created_at          INTEGER NOT NULL,
    resolved_at         INTEGER,
    signal_name         TEXT,
    spawn_group_id      TEXT REFERENCES spawn_groups(spawn_group_id),
    wake_run_id         TEXT,
    note_text           TEXT,
    result_json         TEXT,
    CONSTRAINT ck_waits_signal CHECK (kind <> 'signal' OR signal_name IS NOT NULL),
    CONSTRAINT ck_waits_join   CHECK (kind <> 'join' OR spawn_group_id IS NOT NULL)
) STRICT;

CREATE INDEX idx_waits_due
    ON durable_waits (state, due_at, wait_id);

CREATE INDEX idx_waits_thread
    ON durable_waits (thread_id, state, kind, signal_name, created_at);

CREATE TABLE durable_signals (
    signal_id    TEXT PRIMARY KEY NOT NULL,
    thread_id    TEXT NOT NULL REFERENCES threads(thread_id),
    name         TEXT NOT NULL,
    state        TEXT NOT NULL CONSTRAINT ck_signals_state CHECK (state IN ('pending', 'consumed', 'expired')),
    created_at   INTEGER NOT NULL,
    consumed_by  TEXT,
    payload_json TEXT NOT NULL
) STRICT;

CREATE INDEX idx_signals_pending
    ON durable_signals (thread_id, name, state, created_at, signal_id);

-- Attributed between-attempt decision gates (`r01` P4).
CREATE TABLE decision_gates (
    gate_id          TEXT PRIMARY KEY NOT NULL,
    thread_id        TEXT NOT NULL REFERENCES threads(thread_id),
    task_id          TEXT REFERENCES delegated_tasks(task_id),
    human_only       INTEGER NOT NULL DEFAULT 1 CONSTRAINT ck_gates_human CHECK (human_only IN (0, 1)),
    status           TEXT NOT NULL CONSTRAINT ck_gates_status CHECK (status IN ('pending', 'resolved', 'timed_out', 'cancelled')),
    on_expiry        TEXT NOT NULL CONSTRAINT ck_gates_expiry CHECK (on_expiry IN ('stay_blocked', 'deny', 'use_default')),
    expires_at       INTEGER NOT NULL,
    resolved_by_kind TEXT,
    resolved_by_id   TEXT,
    created_at       INTEGER NOT NULL,
    resolved_at      INTEGER,
    question         TEXT NOT NULL,
    options_json     TEXT NOT NULL,
    resolution_json  TEXT
) STRICT;

CREATE INDEX idx_decision_gates_due
    ON decision_gates (status, expires_at, gate_id);

-- Generic core timer table for extensions (I-16), stall detection, and notification debounce.
-- NEVER touched by `RescheduleAfterClockSetback` (DEF-15).
CREATE TABLE due_timers (
    timer_id     TEXT PRIMARY KEY NOT NULL,
    owner_kind   TEXT NOT NULL,   -- open enum
    owner_id     TEXT NOT NULL,
    thread_id    TEXT,
    due_at       INTEGER NOT NULL,
    generation   INTEGER NOT NULL,
    payload_json TEXT NOT NULL
) STRICT;

CREATE INDEX idx_due_timers_due
    ON due_timers (due_at, timer_id);

-- ============================================================================
-- 9. Runtime Requests, Attention Inbox, Policy Audit & Evidence Check Receipts
-- ============================================================================
CREATE TABLE runtime_requests (
    request_id              TEXT PRIMARY KEY NOT NULL,
    thread_id               TEXT NOT NULL REFERENCES threads(thread_id),
    run_id                  TEXT NOT NULL REFERENCES runs(run_id),
    attempt_id              TEXT NOT NULL REFERENCES provider_turn_attempts(attempt_id),
    kind                    TEXT NOT NULL CONSTRAINT ck_req_kind CHECK (kind IN ('approval', 'user_question', 'elicitation', 'secret_request')),
    status                  TEXT NOT NULL CONSTRAINT ck_req_status CHECK (status IN ('pending', 'answered', 'cancelled', 'expired')),
    response_mode           TEXT NOT NULL DEFAULT 'live' CONSTRAINT ck_req_resp_mode CHECK (response_mode IN ('live', 'message', 'not_resumable')),
    answer_delivery         TEXT CONSTRAINT ck_req_ans_deliv CHECK (answer_delivery IS NULL OR answer_delivery IN ('recorded', 'delivered', 'undeliverable')),
    escalated_to_thread_id  TEXT REFERENCES threads(thread_id),
    escalated_from_task_id  TEXT REFERENCES delegated_tasks(task_id),
    requested_by_native_id  TEXT,
    asking_runtime_mode     TEXT NOT NULL CONSTRAINT ck_req_ask_rt CHECK (asking_runtime_mode IN ('approval-required', 'auto-accept-edits', 'auto', 'full-access')),
    asking_interaction_mode TEXT NOT NULL CONSTRAINT ck_req_ask_ix CHECK (asking_interaction_mode IN ('plan', 'default')),
    answered_by_kind        TEXT,
    answered_by_id          TEXT,
    rule_id                 TEXT,
    subject_digest          TEXT,
    expires_at              INTEGER,
    created_at              INTEGER NOT NULL,
    resolved_at             INTEGER,
    payload_json            TEXT NOT NULL,
    -- Non-secret answers only; SecretRequest stores ONLY opaque {"secret_handle_id": "..."}:
    answer_json             TEXT
) STRICT;

CREATE INDEX idx_runtime_requests_thread_pending
    ON runtime_requests (thread_id, created_at, request_id)
    WHERE status = 'pending';

CREATE INDEX idx_runtime_requests_escalated_pending
    ON runtime_requests (escalated_to_thread_id, created_at, request_id)
    WHERE escalated_to_thread_id IS NOT NULL AND status = 'pending';

-- Writer-owned durable human attention inbox (R20 P1, R25 C5). Non-partial covering index trims LIMIT cleanly.
CREATE TABLE attention_items (
    attention_id   TEXT PRIMARY KEY NOT NULL,
    project_id     TEXT NOT NULL REFERENCES projects(project_id),
    thread_id      TEXT REFERENCES threads(thread_id),
    root_thread_id TEXT,
    run_id         TEXT,
    state          TEXT NOT NULL CONSTRAINT ck_attn_state CHECK (state IN ('open', 'snoozed', 'resolved')),
    rank           INTEGER NOT NULL CONSTRAINT ck_attn_rank CHECK (rank BETWEEN 0 AND 4),
    due_at         INTEGER NOT NULL,          -- i64::MAX when no deadline
    opened_at      INTEGER NOT NULL,
    notify_after   INTEGER NOT NULL,          -- opened_at + 2_000 ms flicker settle window
    snoozed_until  INTEGER,
    seen_at        INTEGER,
    resolved_at    INTEGER,
    source_kind    TEXT NOT NULL,             -- open enum: approval | input | block | failure | review | ...
    source_id      TEXT NOT NULL,
    block_reason   TEXT CONSTRAINT ck_attn_block_reason CHECK (block_reason IS NULL OR block_reason IN ('outcome_unknown', 'crash_review', 'answer_undelivered', 'stuck_obligation', 'stuck_suspected', 'budget_exhausted', 'review_gate_blocked', 'remote_unreachable', 'policy_denial_budget')),
    resolution     TEXT,
    last_sequence  INTEGER NOT NULL,
    headline       TEXT NOT NULL CONSTRAINT ck_attn_headline CHECK (length(headline) <= 200)
) STRICT;

CREATE UNIQUE INDEX ux_attention_source
    ON attention_items (source_kind, source_id);

CREATE INDEX idx_attention_inbox
    ON attention_items (state, rank, due_at, opened_at, attention_id);

CREATE INDEX idx_attention_thread
    ON attention_items (thread_id, state, rank)
    WHERE thread_id IS NOT NULL;

-- Fail-closed policy & human decision audit ledger (R20 P2). Outlives thread purge.
CREATE TABLE approval_decisions (
    decision_id     TEXT PRIMARY KEY NOT NULL,
    request_id      TEXT NOT NULL UNIQUE,
    thread_id       TEXT NOT NULL,
    decided_at      INTEGER NOT NULL,
    verdict         TEXT NOT NULL CONSTRAINT ck_apdec_verdict CHECK (verdict IN ('allow', 'deny')),
    decided_by      TEXT NOT NULL CONSTRAINT ck_apdec_by CHECK (decided_by IN ('human', 'policy', 'timeout')),
    scope           TEXT NOT NULL CONSTRAINT ck_apdec_scope CHECK (scope IN ('once', 'run', 'thread', 'project')),
    policy_revision INTEGER NOT NULL,
    rule_id         TEXT,
    batch_id        TEXT,
    subject_digest  TEXT NOT NULL,
    subject_json    TEXT NOT NULL,
    feedback        TEXT,
    CONSTRAINT ck_apdec_timeout_never_allows CHECK (decided_by <> 'timeout' OR verdict = 'deny')
) STRICT;

-- Runtime-observed verification evidence bound to exact subject/checkpoint ref (R07 P2, R20 P4).
CREATE TABLE check_receipts (
    task_id     TEXT NOT NULL REFERENCES delegated_tasks(task_id),
    check_id    TEXT NOT NULL,
    subject_ref TEXT NOT NULL,
    provenance  TEXT NOT NULL CONSTRAINT ck_checks_prov CHECK (provenance IN ('observed_by_runtime', 'claimed_by_agent')),
    verdict     TEXT NOT NULL CONSTRAINT ck_checks_verdict CHECK (verdict IN ('passed', 'failed', 'timed_out', 'lost')),
    exit_code   INTEGER,
    started_at  INTEGER NOT NULL,
    ended_at    INTEGER,
    output_tail TEXT,
    PRIMARY KEY (task_id, check_id, subject_ref)
) STRICT;

-- Thread-level review gate projection (`F-12`; mutated by ApproveReviewGate, WaiveReviewGate, HostCheckRecorded/Failed).
CREATE TABLE review_gates (
    thread_id        TEXT PRIMARY KEY NOT NULL REFERENCES threads(thread_id),
    state            TEXT NOT NULL CONSTRAINT ck_review_gates_state CHECK (state IN ('pending', 'approved', 'waived', 'blocked')),
    seen_subject_ref TEXT,
    waiver_reason    TEXT,
    updated_at       INTEGER NOT NULL
) STRICT, WITHOUT ROWID;

-- ============================================================================
-- 10. Mandatory Hierarchical Budget Envelopes (I-14; outlives thread purge)
-- ============================================================================
CREATE TABLE budget_scopes (
    scope_id         TEXT PRIMARY KEY NOT NULL,
    parent_scope_id  TEXT REFERENCES budget_scopes(scope_id),
    root_thread_id   TEXT NOT NULL,
    owner_kind       TEXT NOT NULL CONSTRAINT ck_budget_owner CHECK (owner_kind IN ('project', 'tree', 'run', 'task', 'spawn_group', 'trigger')),
    owner_id         TEXT NOT NULL,
    carved           INTEGER NOT NULL DEFAULT 0 CONSTRAINT ck_budget_carved CHECK (carved IN (0, 1)),
    state            TEXT NOT NULL CONSTRAINT ck_budget_state CHECK (state IN ('open', 'wrap_up', 'latched', 'closed')),
    notified_pct     INTEGER NOT NULL DEFAULT 0,
    deadline_at      INTEGER,
    limit_microusd   INTEGER, spent_microusd   INTEGER NOT NULL DEFAULT 0, held_microusd   INTEGER NOT NULL DEFAULT 0,
    limit_tokens     INTEGER, spent_tokens     INTEGER NOT NULL DEFAULT 0, held_tokens     INTEGER NOT NULL DEFAULT 0,
    limit_turns      INTEGER, spent_turns      INTEGER NOT NULL DEFAULT 0,
    limit_tool_calls INTEGER, spent_tool_calls INTEGER NOT NULL DEFAULT 0,
    limit_spawns     INTEGER, spent_spawns     INTEGER NOT NULL DEFAULT 0,
    created_at       INTEGER NOT NULL,
    updated_at       INTEGER NOT NULL
) STRICT, WITHOUT ROWID;

CREATE INDEX idx_budget_deadline
    ON budget_scopes (state, deadline_at, scope_id);

CREATE INDEX idx_budget_root
    ON budget_scopes (root_thread_id, owner_kind, owner_id);

-- ============================================================================
-- 11. 4-Lane Transactional Effect Outbox + Pre-Filtered Runnable Heads (24 Kinds)
-- ============================================================================
CREATE TABLE effect_outbox (
    effect_id              TEXT PRIMARY KEY NOT NULL,
    seq_order              INTEGER NOT NULL UNIQUE,
    lane                   TEXT NOT NULL CONSTRAINT ck_outbox_lane CHECK (lane IN ('control', 'turns', 'titles', 'housekeeping')),
    admission_class        TEXT NOT NULL DEFAULT 'other' CONSTRAINT ck_outbox_class CHECK (admission_class IN (
                               'interrupt', 'foreground', 'delegate', 'other'
                           )),
    kind                   TEXT NOT NULL,   -- open enum (24 known + Ext + Unknown)
    status                 TEXT NOT NULL CONSTRAINT ck_outbox_status CHECK (status IN ('pending', 'running', 'completed', 'failed', 'cancelled')),
    thread_id              TEXT,
    run_id                 TEXT,
    attempt_id             TEXT,
    provider_instance_id   TEXT,
    model                  TEXT,
    restore_files          INTEGER NOT NULL DEFAULT 1 CONSTRAINT ck_outbox_restore CHECK (restore_files IN (0, 1)),
    deleted_thread_cleanup INTEGER NOT NULL DEFAULT 0 CONSTRAINT ck_outbox_del_clean CHECK (deleted_thread_cleanup IN (0, 1)),
    claim_token            TEXT,
    dedupe_key             TEXT,
    priority               INTEGER NOT NULL DEFAULT 0,
    attempt_count          INTEGER NOT NULL DEFAULT 0,
    max_attempts           INTEGER NOT NULL DEFAULT 5,
    payload_v              INTEGER NOT NULL DEFAULT 1,
    failure_class          TEXT,            -- transient_exhausted | refused | undecodable | crash_loop
    redrive_count          INTEGER NOT NULL DEFAULT 0,
    resolved_at            INTEGER,         -- set by DismissEffect -> row becomes prunable
    resolution_note        TEXT,            -- operator dismissal note set by DismissEffect (F-12)
    available_at           INTEGER NOT NULL, -- retry backoff ONLY (NEVER calendar timers; DEF-15)
    claimed_at             INTEGER,
    completed_at           INTEGER,
    created_at             INTEGER NOT NULL,
    last_error             TEXT,
    payload_json           TEXT NOT NULL
) STRICT;

CREATE TABLE effect_runnable_heads (
    effect_id              TEXT PRIMARY KEY NOT NULL REFERENCES effect_outbox(effect_id),
    lane                   TEXT NOT NULL CONSTRAINT ck_heads_lane CHECK (lane IN ('control', 'turns', 'titles', 'housekeeping')),
    admission_class        TEXT NOT NULL CONSTRAINT ck_heads_class CHECK (admission_class IN (
                               'interrupt', 'foreground', 'delegate', 'other'
                           )),
    deleted_thread_cleanup INTEGER NOT NULL DEFAULT 0 CONSTRAINT ck_heads_del_clean CHECK (deleted_thread_cleanup IN (0, 1)),
    available_at           INTEGER NOT NULL,
    priority               INTEGER NOT NULL DEFAULT 0,
    seq_order              INTEGER NOT NULL,
    thread_id              TEXT,
    provider_instance_id   TEXT,
    model                  TEXT
) STRICT, WITHOUT ROWID;

CREATE INDEX idx_effect_runnable_heads_claim
    ON effect_runnable_heads (
        lane, admission_class, deleted_thread_cleanup, available_at, priority DESC, seq_order
    );

CREATE INDEX idx_effect_runnable_heads_thread
    ON effect_runnable_heads (thread_id)
    WHERE thread_id IS NOT NULL;

CREATE INDEX idx_effect_outbox_thread_unsettled
    ON effect_outbox (
        thread_id, seq_order, kind, status, admission_class, restore_files,
        deleted_thread_cleanup, available_at, priority
    )
    WHERE thread_id IS NOT NULL AND status IN ('pending', 'running');

CREATE INDEX idx_effect_outbox_claim_token
    ON effect_outbox (claim_token)
    WHERE claim_token IS NOT NULL AND status = 'running';

CREATE INDEX idx_effect_outbox_triage
    ON effect_outbox (status, resolved_at, completed_at);

CREATE UNIQUE INDEX ux_effect_outbox_dedupe_unsettled
    ON effect_outbox (dedupe_key)
    WHERE dedupe_key IS NOT NULL AND status IN ('pending', 'running');

-- ============================================================================
-- 12. Workspaces, Obligation Sagas, Resource Leases, Checkpoints & Settle Scripts
-- ============================================================================
CREATE TABLE isolation_workspaces (
    workspace_id   TEXT PRIMARY KEY NOT NULL,
    thread_id      TEXT NOT NULL REFERENCES threads(thread_id),
    repo_key       TEXT NOT NULL,
    status         TEXT NOT NULL CONSTRAINT ck_ws_status CHECK (status IN ('preparing', 'ready', 'removing', 'removed', 'failed')),
    kind           TEXT NOT NULL,    -- open enum
    locality       TEXT NOT NULL DEFAULT 'local',
    workspace_root TEXT NOT NULL,
    admin_name     TEXT,
    branch         TEXT,
    base_oid       TEXT,
    lock_token     TEXT NOT NULL,    -- written BEFORE `git worktree add --lock --reason`
    created_at     INTEGER NOT NULL,
    updated_at     INTEGER NOT NULL
) STRICT;

CREATE INDEX idx_isolation_repo_status
    ON isolation_workspaces (repo_key, status);

CREATE TABLE obligations (
    obligation_id TEXT PRIMARY KEY NOT NULL,
    scope_id      TEXT NOT NULL,
    ordinal       INTEGER NOT NULL,
    thread_id     TEXT NOT NULL REFERENCES threads(thread_id),
    state         TEXT NOT NULL CONSTRAINT ck_oblig_state CHECK (state IN ('intended', 'held', 'transferred', 'undoing', 'undone', 'stuck')),
    created_at    INTEGER NOT NULL,
    updated_at    INTEGER NOT NULL,
    kind          TEXT NOT NULL,     -- open enum
    external_key  TEXT NOT NULL,
    expected_json TEXT NOT NULL,
    observed_json TEXT,
    last_error    TEXT
) STRICT;

CREATE UNIQUE INDEX ux_obligations_scope_ordinal
    ON obligations (scope_id, ordinal);

CREATE UNIQUE INDEX ux_obligations_live_key
    ON obligations (kind, external_key)
    WHERE state IN ('intended', 'held', 'undoing', 'stuck');

CREATE TABLE resource_leases (
    pool         TEXT NOT NULL,      -- e.g. 'port_block', 'gpu_encoder', 'exclusive_workspace'
    slot         INTEGER NOT NULL,
    workspace_id TEXT NOT NULL REFERENCES isolation_workspaces(workspace_id),
    acquired_at  INTEGER NOT NULL,
    PRIMARY KEY (pool, slot)
) STRICT, WITHOUT ROWID;

CREATE TABLE checkpoints (
    checkpoint_id           TEXT PRIMARY KEY NOT NULL,
    thread_id               TEXT NOT NULL REFERENCES threads(thread_id),
    run_id                  TEXT NOT NULL REFERENCES runs(run_id),
    phase                   TEXT NOT NULL CONSTRAINT ck_cp_phase CHECK (phase IN ('baseline', 'post_turn')),
    provider_kind           TEXT NOT NULL,   -- open enum
    external_ref            TEXT NOT NULL,
    head_oid                TEXT,
    branch_name             TEXT,
    span_start_seq          INTEGER NOT NULL DEFAULT 0,
    span_end_seq            INTEGER NOT NULL DEFAULT 0,
    shared                  INTEGER NOT NULL DEFAULT 0 CONSTRAINT ck_cp_shared CHECK (shared IN (0, 1)),
    pinned                  INTEGER NOT NULL DEFAULT 0 CONSTRAINT ck_cp_pinned CHECK (pinned IN (0, 1)),
    created_at              INTEGER NOT NULL,
    overlapped_run_ids_json TEXT NOT NULL DEFAULT '[]',
    metadata_json           TEXT NOT NULL
) STRICT;

CREATE INDEX idx_checkpoints_thread_run
    ON checkpoints (thread_id, run_id, phase);

CREATE TABLE pending_settle_scripts (
    script_id      TEXT PRIMARY KEY NOT NULL,
    thread_id      TEXT NOT NULL REFERENCES threads(thread_id),
    project_id     TEXT NOT NULL REFERENCES projects(project_id),
    workspace_root TEXT NOT NULL,
    isolation_ref  TEXT,
    status         TEXT NOT NULL CONSTRAINT ck_settle_status CHECK (status IN ('pending', 'running', 'completed', 'failed', 'cancelled')),
    attempt_count  INTEGER NOT NULL DEFAULT 0,
    available_at   INTEGER NOT NULL,
    created_at     INTEGER NOT NULL,
    updated_at     INTEGER NOT NULL,
    script_json    TEXT NOT NULL,
    last_error     TEXT
) STRICT;

CREATE INDEX idx_pending_settle_due
    ON pending_settle_scripts (status, available_at, created_at)
    WHERE status = 'pending';

-- ============================================================================
-- 13. Scoped Artifact Registry / Blackboard, Unified Transfers & Compaction (I-15)
-- ============================================================================
CREATE TABLE artifact_blobs (
    sha256     TEXT PRIMARY KEY NOT NULL CONSTRAINT ck_blob_sha CHECK (length(sha256) = 64),
    byte_len   INTEGER NOT NULL CONSTRAINT ck_blob_len CHECK (byte_len >= 0),
    storage    TEXT NOT NULL CONSTRAINT ck_blob_storage CHECK (storage IN ('inline', 'file')),
    created_at INTEGER NOT NULL,
    body       BLOB,
    CONSTRAINT ck_blob_inline CHECK ((storage = 'inline') = (body IS NOT NULL))
) STRICT;

CREATE TABLE artifacts (
    artifact_id  TEXT PRIMARY KEY NOT NULL,
    scope_kind   TEXT NOT NULL CONSTRAINT ck_art_scope CHECK (scope_kind IN ('thread', 'root', 'project')),
    scope_id     TEXT NOT NULL,
    name         TEXT NOT NULL,
    kind         TEXT NOT NULL,
    head_version INTEGER NOT NULL CONSTRAINT ck_art_head CHECK (head_version >= 1),
    updated_seq  INTEGER NOT NULL,
    created_at   INTEGER NOT NULL,
    updated_at   INTEGER NOT NULL,
    retired_at   INTEGER
) STRICT;

CREATE UNIQUE INDEX ux_artifacts_scope_name
    ON artifacts (scope_kind, scope_id, name);

CREATE INDEX idx_artifacts_scope_changed
    ON artifacts (scope_kind, scope_id, updated_seq, artifact_id);

CREATE TABLE artifact_versions (
    artifact_id        TEXT NOT NULL REFERENCES artifacts(artifact_id),
    version            INTEGER NOT NULL CONSTRAINT ck_artv_ver CHECK (version >= 1),
    sha256             TEXT NOT NULL REFERENCES artifact_blobs(sha256),
    media_type         TEXT NOT NULL,
    token_estimate     INTEGER NOT NULL,
    origin             TEXT NOT NULL CONSTRAINT ck_artv_origin CHECK (origin IN ('agent', 'user', 'host', 'imported')),
    producer_thread_id TEXT,
    producer_run_id    TEXT,
    created_at         INTEGER NOT NULL,
    summary            TEXT NOT NULL CONSTRAINT ck_artv_summary CHECK (length(summary) <= 1200),
    schema_ref         TEXT,
    PRIMARY KEY (artifact_id, version)
) STRICT;

CREATE INDEX idx_artifact_versions_blob
    ON artifact_versions (sha256);

CREATE TABLE artifact_pins (
    holder_kind TEXT NOT NULL CONSTRAINT ck_artpin_kind CHECK (holder_kind IN ('task_input', 'task_result', 'transfer', 'compaction', 'message')),
    holder_id   TEXT NOT NULL,
    artifact_id TEXT NOT NULL,
    version     INTEGER NOT NULL,
    PRIMARY KEY (holder_kind, holder_id, artifact_id, version),
    FOREIGN KEY (artifact_id, version) REFERENCES artifact_versions(artifact_id, version)
) STRICT, WITHOUT ROWID;

CREATE INDEX idx_artifact_pins_version
    ON artifact_pins (artifact_id, version);

CREATE TABLE board_cursors (
    thread_id  TEXT NOT NULL REFERENCES threads(thread_id),
    scope_kind TEXT NOT NULL,
    scope_id   TEXT NOT NULL,
    seen_seq   INTEGER NOT NULL,
    PRIMARY KEY (thread_id, scope_kind, scope_id)
) STRICT, WITHOUT ROWID;

-- Unified context transfer ledger replacing `context_handoffs` (DEF-11, I-15).
CREATE TABLE context_transfers (
    transfer_id          TEXT PRIMARY KEY NOT NULL,
    target_thread_id     TEXT NOT NULL REFERENCES threads(thread_id),
    kind                 TEXT NOT NULL CONSTRAINT ck_xfer_kind CHECK (kind IN ('fork', 'provider_handoff', 'merge_back', 'subagent_spawn', 'import')),
    status               TEXT NOT NULL CONSTRAINT ck_xfer_status CHECK (status IN ('pending', 'delivering', 'uncertain', 'consumed', 'superseded', 'failed')),
    source_thread_id     TEXT,
    source_run_id        TEXT,
    source_item_ordinal  INTEGER,
    source_checkpoint_id TEXT,
    base_transfer_id     TEXT REFERENCES context_transfers(transfer_id),
    strategy             TEXT CONSTRAINT ck_xfer_strat CHECK (strategy IS NULL OR strategy IN ('native_fork', 'full_pack', 'delta_pack')),
    consuming_run_id     TEXT REFERENCES runs(run_id),
    delivery_native_ref  TEXT,
    delivery_attempt_id  TEXT,
    pack_artifact_id     TEXT,
    pack_version         INTEGER,
    pack_tokens          INTEGER,
    created_at           INTEGER NOT NULL,
    updated_at           INTEGER NOT NULL,
    failure_code         TEXT,
    payload_json         TEXT NOT NULL,
    FOREIGN KEY (pack_artifact_id, pack_version) REFERENCES artifact_versions(artifact_id, version),
    CONSTRAINT ck_xfer_attempt CHECK (status NOT IN ('delivering', 'uncertain') OR delivery_attempt_id IS NOT NULL)
) STRICT;

CREATE INDEX idx_transfers_target_open
    ON context_transfers (target_thread_id, created_at, transfer_id)
    WHERE status IN ('pending', 'delivering', 'uncertain');

CREATE UNIQUE INDEX ux_transfers_merge_back_open
    ON context_transfers (target_thread_id)
    WHERE kind = 'merge_back' AND status IN ('pending', 'delivering', 'uncertain');

CREATE INDEX idx_transfers_source
    ON context_transfers (source_thread_id, created_at);

CREATE TABLE thread_context_state (
    thread_id            TEXT PRIMARY KEY NOT NULL REFERENCES threads(thread_id),
    context_epoch        INTEGER NOT NULL DEFAULT 0,
    native_thread_ref    TEXT,
    used_tokens          INTEGER,
    window_tokens        INTEGER,
    provider_compacts_at INTEGER,
    cache_ttl_ms         INTEGER,
    cache_expires_at     INTEGER,
    prefix_hash          TEXT,
    last_miss_cause      TEXT,
    updated_at           INTEGER NOT NULL
) STRICT, WITHOUT ROWID;

CREATE INDEX idx_context_state_cache_due
    ON thread_context_state (cache_expires_at, thread_id);

CREATE TABLE compaction_jobs (
    compaction_id  TEXT PRIMARY KEY NOT NULL,
    thread_id      TEXT NOT NULL REFERENCES threads(thread_id),
    tier           TEXT NOT NULL CONSTRAINT ck_comp_tier CHECK (tier IN ('background', 'idle', 'hard', 'manual')),
    state          TEXT NOT NULL CONSTRAINT ck_comp_state CHECK (state IN ('preparing', 'ready', 'applying', 'applied', 'failed', 'invalidated')),
    context_epoch  INTEGER NOT NULL,
    through_run_id TEXT NOT NULL REFERENCES runs(run_id),
    boot_id        TEXT NOT NULL,
    tokens_before  INTEGER,
    tokens_after   INTEGER,
    created_at     INTEGER NOT NULL,
    updated_at     INTEGER NOT NULL,
    native_cut_ref TEXT,
    failure_code   TEXT,
    CONSTRAINT ck_comp_smaller CHECK (state <> 'applied' OR tokens_after IS NULL OR tokens_before IS NULL OR tokens_after < tokens_before)
) STRICT;

CREATE UNIQUE INDEX ux_compaction_live
    ON compaction_jobs (thread_id)
    WHERE state IN ('preparing', 'ready', 'applying');

CREATE INDEX idx_compaction_boot
    ON compaction_jobs (state, boot_id);

-- ============================================================================
-- 14. Multi-Host Federation & Companion Device Seam (I-13, R21 P2/P4)
-- ============================================================================
CREATE TABLE environment_links (
    link_id             TEXT PRIMARY KEY NOT NULL,
    environment_id      TEXT NOT NULL UNIQUE,
    label               TEXT NOT NULL,
    pinned_pubkey_hex   TEXT NOT NULL,
    secret_name         TEXT NOT NULL,    -- opaque keychain/0600-file ref; NEVER token value
    mode_ceiling        TEXT NOT NULL CONSTRAINT ck_links_ceil CHECK (mode_ceiling IN ('approval-required', 'auto-accept-edits', 'auto', 'full-access')),
    operator_grant      INTEGER NOT NULL DEFAULT 0 CONSTRAINT ck_links_op CHECK (operator_grant IN (0, 1)),
    state               TEXT NOT NULL CONSTRAINT ck_links_state CHECK (state IN ('active', 'paused', 'identity_conflict', 'revoked')),
    capabilities_json   TEXT NOT NULL,
    created_at          INTEGER NOT NULL,
    updated_at          INTEGER NOT NULL
) STRICT;

-- No FK to delegated_tasks: owed stops MUST outlive parent deletion (R21 §2.5).
CREATE TABLE remote_children (
    task_id               TEXT PRIMARY KEY NOT NULL,
    environment_id        TEXT NOT NULL,
    launch_id             TEXT NOT NULL UNIQUE,
    launch_state          TEXT NOT NULL CONSTRAINT ck_rem_state CHECK (launch_state IN ('intent', 'sent', 'accepted', 'refused', 'outcome_unknown')),
    sent_peer_log_run     TEXT,
    sent_peer_sequence    INTEGER,
    remote_thread_id      TEXT,
    remote_run_id         TEXT,
    observed_log_run      TEXT,
    observed_sequence     INTEGER,
    last_observed_at      INTEGER,
    stop_generation       INTEGER NOT NULL DEFAULT 0,
    stop_confirmed_gen    INTEGER NOT NULL DEFAULT 0,
    needs_work            INTEGER NOT NULL CONSTRAINT ck_rem_work CHECK (needs_work IN (0, 1)),
    pending_question_json TEXT,
    launch_json           TEXT NOT NULL
) STRICT;

CREATE INDEX idx_remote_children_owed
    ON remote_children (environment_id, task_id)
    WHERE needs_work = 1;

CREATE TABLE client_devices (
    device_id       TEXT PRIMARY KEY NOT NULL,
    label           TEXT NOT NULL,
    token_sha256    TEXT NOT NULL UNIQUE,
    pubkey_hex      TEXT,
    scopes          INTEGER NOT NULL,
    mode_ceiling    TEXT NOT NULL CONSTRAINT ck_dev_ceil CHECK (mode_ceiling IN ('approval-required', 'auto-accept-edits', 'auto', 'full-access')),
    expires_at      INTEGER NOT NULL,
    revoked_at      INTEGER,
    last_seen_at    INTEGER,
    created_at      INTEGER NOT NULL
) STRICT;

-- ============================================================================
-- 15. Contentless FTS5 Thread Search Index (Ranked bm25 + porter; Zero Triggers)
-- ============================================================================
CREATE TABLE thread_search_docs (
    doc_id    INTEGER PRIMARY KEY,
    thread_id TEXT NOT NULL UNIQUE REFERENCES threads(thread_id)
) STRICT;

CREATE VIRTUAL TABLE thread_search_fts USING fts5(
    title_norm,
    summary_norm,
    cjk_bigrams,
    content='',
    contentless_delete=1,
    tokenize='porter unicode61 remove_diacritics 2'
);
```

### 4.3 Canonical Hot-Path Query Contracts (`bsqlite`-Verified)

Hot bounded-`LIMIT` queries use **non-partial** indexes (`all_stripped = true`). Partial-index queries specify **`INDEXED BY <idx_name>`** with syntactically implied top-level `WHERE` conjuncts. FTS5 queries always match on the table name (never an alias) and order by `bm25` (R24 §1.3):

```sql
-- 1a. Claim runnable effect heads per `(lane, admission_class, deleted_thread_cleanup)` in reserve order (B8).
SELECT effect_id, provider_instance_id, model, available_at, priority, seq_order
FROM effect_runnable_heads
WHERE lane = ?1
  AND admission_class = ?2
  AND deleted_thread_cleanup = ?3
  AND available_at <= ?4
ORDER BY available_at ASC, priority DESC, seq_order ASC
LIMIT ?5;

-- 1a-next. Keyset continuation page under active `QuotaFilter` (max 16 pages x 32 rows = 512 rows):
SELECT effect_id, provider_instance_id, model, available_at, priority, seq_order
FROM effect_runnable_heads
WHERE lane = ?1
  AND admission_class = ?2
  AND deleted_thread_cleanup = ?3
  AND available_at <= ?4
  AND (
      available_at > ?5
      OR (available_at = ?5 AND priority < ?6)
      OR (available_at = ?5 AND priority = ?6 AND seq_order > ?7)
  )
ORDER BY available_at ASC, priority DESC, seq_order ASC
LIMIT ?8;

-- 1b. Fetch claimed effect payload by PK after claim (`status = 'running', attempt_count = attempt_count + 1, claim_token = ?`; F-16):
SELECT effect_id, seq_order, lane, admission_class, kind, status, thread_id, run_id, attempt_id,
       provider_instance_id, model, restore_files, deleted_thread_cleanup, dedupe_key, priority,
       attempt_count, max_attempts, payload_v, failure_class, redrive_count, resolved_at,
       resolution_note, available_at, claimed_at, completed_at, payload_json, last_error, created_at
FROM effect_outbox
WHERE effect_id = ?1;

-- 2. Recompute runnable heads for thread_id = ?1: loads ALL unsettled rows (`pending` + `running`):
SELECT effect_id, seq_order, lane, admission_class, kind, status, restore_files,
       deleted_thread_cleanup, available_at, priority, provider_instance_id, model
FROM effect_outbox INDEXED BY idx_effect_outbox_thread_unsettled
WHERE thread_id IS NOT NULL
  AND thread_id = ?1
  AND status IN ('pending', 'running')
ORDER BY seq_order ASC;

-- 3. Pop next unheld queued run in one lane (non-partial index -> trimmed LIMIT 1; skips queue_held = 1):
SELECT run_id, queue_lane, queue_position, requested_at
FROM runs
WHERE thread_id = ?1
  AND status = 'queued'
  AND queue_held = 0
  AND queue_lane = ?2
ORDER BY queue_position ASC, requested_at ASC, run_id ASC
LIMIT 1;

-- 4. Ranked FTS5 search joining contentless rowid through thread_search_docs (table name, NOT alias; R24 §1.3):
SELECT d.thread_id
FROM thread_search_fts
JOIN thread_search_docs d ON d.doc_id = thread_search_fts.rowid
WHERE thread_search_fts MATCH ?1
ORDER BY bm25(thread_search_fts, 5.0, 1.0, 1.0)
LIMIT ?2;

-- 5. Fleet attention inbox keyset page (non-partial index -> O(log N) covering trim; R20 §3.1):
SELECT attention_id, project_id, thread_id, root_thread_id, rank, due_at, opened_at, source_kind, source_id, headline
FROM attention_items
WHERE state = 'open'
ORDER BY rank ASC, due_at ASC, opened_at ASC, attention_id ASC
LIMIT ?1;

-- 6. Atomic hierarchical budget reservation (all ancestor scopes in one guarded UPDATE ... RETURNING; R19/R24):
UPDATE budget_scopes
SET held_tokens = held_tokens + ?1, updated_at = ?2
WHERE scope_id IN (?3, ?4, ?5)
  AND state IN ('open', 'wrap_up')
  AND (limit_tokens IS NULL OR spent_tokens + held_tokens + ?1 <= limit_tokens)
RETURNING scope_id;

-- 7. Two-step fork history page (avoids 23 ms full-join sort in bsqlite; <0.1 ms; R22 §3.3):
-- Step 7a: fetch <= 8 member runs from `thread_history_members` by PK (`position DESC LIMIT 8`).
-- Step 7b: for each run, fetch items via `idx_turn_items_run_ordinal` respecting `max_item_ordinal`.

-- 8. Transfer uncertain-delivery guard (I-15; never resends to same native session; R22 tested):
UPDATE context_transfers
SET status = 'delivering', delivery_attempt_id = ?1, delivery_native_ref = ?2, updated_at = ?3
WHERE transfer_id = ?4
  AND (status = 'pending' OR (status = 'uncertain' AND delivery_native_ref <> ?2))
RETURNING transfer_id;
```

### 4.4 Single-Writer `WriteReq` Contract, Atomic 5-Artifact Commit & Ambiguous-Commit Protocol

Because Blood `0.0.25` forbids sending capturing closures across channels, **every** write to `StoreWriter` is a closed `WriteReq` enum variant evaluated synchronously inside the single `StoreWriter` actor task using `bsqlite.Database.transaction_immediate` and `Database.returning_params`:

```blood
namespace orch.store

/// Typed persistence errors returned across `StoreWriter` and `StoreReaderPool` (B10).
@derive(Eq, Show)
pub enum StoreError {
    Busy { message: str },
    Full { message: str },
    Io { message: str },
    Poisoned { message: str },
    Constraint { code: str, message: str },
    Corrupt { message: str },
    InvalidState { message: str },
    NotFound { entity: str, id: str },
    Unsupported { message: str },
}

pub enum CommitOutcome {
    Committed {
        receipt: CommandReceipt,
        events: Vec<DomainEvent>,
        woken_lanes: Vec<EffectLane>,
    },
    Duplicate {
        existing: CommandReceipt,
    },
    Conflict {
        command_id: CommandId,
        reason: str,
    },
    RejectedWithoutReceipt {
        code: str,
        message: str,
    },
}

/// Key identifying a rate-limited provider/model pair skipped during `Turns` claim paging (B8, B10).
@derive(Eq, Hash, Show, std.Json)
pub struct QuotaBlockKey {
    pub provider_instance_id: ProviderInstanceId,
    /// `None` blocks all models on `provider_instance_id`; `Some(m)` blocks only model `m`.
    pub model: Option<str>,
}

/// Explicit `std.SipHash` impl required by `std.SecureMap<QuotaBlockKey, LaunchBucket>` (`N-03`).
/// IDs are printable ASCII without whitespace (§3.1), so `\n` is an unambiguous separator.
impl std.SipHash for QuotaBlockKey {
    fn sip_hash(x: QuotaBlockKey, key: std.crypto.SipKey) -> u64 {
        let id = ProviderInstanceId.as_str(x.provider_instance_id)
        let canon = match x.model { .Some(m) => "${id}\n1${m}", .None => "${id}\n0" }
        std.SipHash.sip_hash(canon, key)
    }
}

/// Sealed linear typestate tokens owned and minted by `orch.store` (`F-01`, `F-04`, `F-10`, `N-02`).
/// All fields are `priv` (preventing foreign field retargeting); foreign packages transition or
/// discharge tokens exclusively through these `pub` home-namespace functions.
@derive(Eq, Show)
pub struct AttemptKey {
    pub run_id: RunId,
    pub attempt_id: AttemptId,
}

pub linear struct ClaimedRun     { priv run_id: RunId, priv attempt_id: AttemptId, priv effect_id: EffectId }
pub linear struct BarrierReceipt { priv run_id: RunId, priv attempt_id: AttemptId }
pub linear struct DispatchedRun  { priv run_id: RunId, priv attempt_id: AttemptId }
pub linear struct RefusedRun     { priv run_id: RunId, priv attempt_id: AttemptId }
pub linear struct StepPermit     { priv obligation_id: ObligationId, priv scope_id: str }

/// Flow token constructor called after `AllocateAttempt` commits (`F-01`): verifies `entry.run_id`
/// is `Some`, verifies `entry.attempt_id` matches `attempt_id` if `Some`, and fails unless
/// `entry.kind` is `ProviderTurnStart`, `ProviderTurnRestart`, or `ProviderRuntimeContinue`.
/// Note: `ClaimedRun` is a flow token, not an authority token — `RecordPromptDispatched` Clause 1
/// re-validates the durable row under the writer so a fabricated `AttemptId` is harmless.
pub fn ClaimedRun.for_attempt(entry: EffectOutboxEntry, attempt_id: AttemptId) -> ClaimedRun fails { StoreError } { ... }
/// Pre-barrier exit (session open failed or cancelled before barrier): no prompt byte crossed.
pub fn ClaimedRun.abandon(move c: ClaimedRun) -> AttemptKey {
    let ClaimedRun { run_id, attempt_id, .. } = move c
    AttemptKey { run_id, attempt_id }
}
/// The ONLY transitions out of `BarrierReceipt` (both consume it; no function maps back).
pub fn BarrierReceipt.into_dispatched(move r: BarrierReceipt) -> DispatchedRun {
    let BarrierReceipt { run_id, attempt_id } = move r
    DispatchedRun { run_id, attempt_id }
}
pub fn BarrierReceipt.into_refused(move r: BarrierReceipt) -> RefusedRun {
    let BarrierReceipt { run_id, attempt_id } = move r
    RefusedRun { run_id, attempt_id }
}
/// Terminal consuming exits for `DispatchedRun` and `RefusedRun` (`N-02`, `F-01`).
pub fn DispatchedRun.finalize_run(move d: DispatchedRun) -> AttemptKey {
    let DispatchedRun { run_id, attempt_id } = move d
    AttemptKey { run_id, attempt_id }
}
pub fn DispatchedRun.hold_unknown_outcome(move d: DispatchedRun) -> AttemptKey {
    let DispatchedRun { run_id, attempt_id } = move d
    AttemptKey { run_id, attempt_id }
}
pub fn RefusedRun.settle_refused(move r: RefusedRun) -> AttemptKey {
    let RefusedRun { run_id, attempt_id } = move r
    AttemptKey { run_id, attempt_id }
}
/// Home-namespace consuming discharge for `StepPermit` (`F-10`, `N-02`).
pub fn StepPermit.redeem(move p: StepPermit) -> ObligationId {
    let StepPermit { obligation_id, .. } = move p
    obligation_id
}

/// Filter passed into `WriteReq.ClaimEffects` on `Turns` when `DelegateLaunchAdmission` has active probes (B8, B10).
@derive(Eq, Show)
pub struct QuotaFilter {
    pub blocked_pairs: Vec<QuotaBlockKey>,
    /// Upper bound on keyset pages scanned per claim tick (default `16`, page size `32` -> <= 512 rows).
    pub max_scan_pages: u32,
}

/// Closed provider-ingestion & attempt-lifecycle batch unit executed inside a rolling SAVEPOINT (B10).
/// Every unit carries its CAS guard (`run_id` / `attempt_id` / `provider_thread_id`).
@derive(Eq, Show)
pub enum ProviderBatchUnit {
    /// Precondition: `run.status == Starting && run.queue_held == 0 && provider_thread.is_active_owner == 1`.
    /// Allocates `provider_turn_attempts` row and sets `runs.active_attempt_id`.
    AllocateAttempt {
        thread_id: ThreadId,
        run_id: RunId,
        attempt_id: AttemptId,
        attempt_ordinal: i64,
        provider_thread_id: ProviderThreadId,
    },
    /// Precondition: `writeIfRunCurrent(run_id, attempt_id)` && `prompt_dispatched_at IS NOT NULL && prompt_accepted == 0`
    /// (else `StaleSkipped`; F-01 Clause 3, N-05). Consumed after `RefusedRun.settle_refused`:
    /// sets `provider_turn_attempts.status = 'refused'`, then if `retryable && restart_resend_count < 3`
    /// cancels all unsettled `Turns` effects of `run_id` in the same transaction (`last_error = 'refused_retry'`;
    /// the worker's later `SettleEffect` on its own row returns `AlreadyCancelled`), transitions
    /// `Starting -> Starting` (`active_attempt_id = NULL`, `restart_resend_count += 1`), and enqueues
    /// `ProviderTurnRestart` with `dedupe_key = "restart:" + run_id`; else executes `failStartingRun`.
    RecordPromptRefused {
        thread_id: ThreadId,
        run_id: RunId,
        attempt_id: AttemptId,
        retryable: bool,
        code: str,
        message: str,
    },
    /// Precondition: `writeIfRunCurrent(run_id, attempt_id)` && `prompt_dispatched_at IS NOT NULL`.
    /// Sets `prompt_accepted = 1`, `provider_turn_id`, optional `native_turn_ref`, `runs.status = 'running'`,
    /// consumes any `delivering` `context_transfers` row (`status = 'consumed'`), and moves any `Claimed`
    /// cohort wake tasks for this run from `Claimed -> Delivered`.
    RecordPromptAccepted {
        thread_id: ThreadId,
        run_id: RunId,
        attempt_id: AttemptId,
        provider_turn_id: ProviderTurnId,
        native_turn_ref: Option<str>,
    },
    /// Precondition: `writeIfRunCurrent(run_id, attempt_id)`. Appends O(chunk) row into `turn_item_chunks`.
    /// Uses `PRAGMA synchronous = NORMAL` strictly for pure text-delta chunk flushes (R24 P3).
    AppendTextDelta {
        thread_id: ThreadId,
        run_id: RunId,
        attempt_id: AttemptId,
        item_id: TurnItemId,
        kind: TurnItemKind,
        redacted_chunk: str,
    },
    /// Precondition: `writeIfRunCurrent(run_id, attempt_id)`. Inserts/updates `ToolCall` / `ToolResult` item
    /// and increments `budget_scopes.spent_tool_calls` inside the same TX.
    UpsertToolCall {
        thread_id: ThreadId,
        run_id: RunId,
        attempt_id: AttemptId,
        item_id: TurnItemId,
        call_id: str,
        status: TurnItemStatus,
        payload_json: str,
    },
    /// Precondition: `writeIfRunCurrent(run_id, attempt_id)`. Marks `SteerApplied` or `SteerDeclined`.
    RecordSteerOutcome {
        thread_id: ThreadId,
        run_id: RunId,
        attempt_id: AttemptId,
        steer_item_id: TurnItemId,
        delivered: bool,
        reason: Option<str>,
    },
    /// Precondition: `writeIfRunCurrent(run_id, attempt_id)`.
    /// Evaluates Policy Engine FIRST (`Deny > Ask > Allow`, §9.1): automatic allow/deny writes
    /// `approval_decisions` + enqueues `RuntimeRequestRespond` with ZERO attention card; `AskHuman`
    /// persists `runtime_requests`, inserts `attention_items`, arms timeout in `due_timers`, and sets
    /// `delegated_tasks.status = 'waiting_for_input'` (DEF-18 / D21).
    OpenRuntimeRequest {
        thread_id: ThreadId,
        run_id: RunId,
        attempt_id: AttemptId,
        request: RuntimeRequestOpenPayload,
    },
    /// Precondition: `guardPendingRequestCancellations` (never overwrites `status = 'answered'`).
    CancelRuntimeRequest {
        thread_id: ThreadId,
        request_id: RequestId,
    },
    /// Precondition: `keepNewerContextUsage` (cumulative counters per attempt; posts `max(0, new - charged)`
    /// delta into `budget_scopes`, evaluates 80%/95%/100% ladder, and updates `thread_context_state`; DEF-21).
    RecordUsageSnapshot {
        thread_id: ThreadId,
        run_id: RunId,
        attempt_id: AttemptId,
        usage: ContextUsage,
        cost_microusd: Option<i64>,
    },
    /// Precondition: `writeIfRunCurrent(run_id, attempt_id)`.
    /// Mirrors read-only native provider subagents into `native_child_runs` and maintains the
    /// `process_bound` `thread_holds` (`holder = 'native:<attempt_id>'`) row (DEF-04 / R25 D4, R13 P3).
    UpsertNativeChildRuns {
        thread_id: ThreadId,
        run_id: RunId,
        attempt_id: AttemptId,
        children: Vec<NativeChildRun>,
    },
    /// Precondition: `writeIfRunCurrent(run_id, attempt_id)`.
    /// Ends run cleanly (`status = 'interrupted', stop_reason = 'usage_limited'`), increments
    /// `usage_limit_chain_count` (capped at `MAX_USAGE_LIMIT_CHAINS = 5`), sets
    /// `threads.usage_limit_resume_at = resume_at_ms`, keeps `work_state = Working` (B6).
    RecordUsageLimitHint {
        thread_id: ThreadId,
        run_id: RunId,
        attempt_id: AttemptId,
        resume_at_ms: i64,
        reason: str,
    },
    /// Precondition: `writeIfRunCurrent(run_id, attempt_id)` (single-shot finalization).
    /// Compacts `turn_item_chunks -> turn_items.text_body`, cancels pending steers/requests,
    /// releases `budget_scopes` reservations, removes `process_bound` native holds, sets attempt & run
    /// terminal status, marks unconsumed `delivering` transfers `uncertain` (I-15), enqueues `CheckpointCapture`,
    /// recomputes `threads.work_state` & `attention_items`, and moves `Delivered -> Acknowledged`.
    FinalizeRun {
        thread_id: ThreadId,
        run_id: RunId,
        attempt_id: AttemptId,
        terminal_status: RunStatus,
        stop_reason: Option<str>,
        failure_code: Option<str>,
        failure_message: Option<str>,
        /// When true (`OutcomeUnknown` / `TransportClosed` post-dispatch without strong ref),
        /// transitions `Starting -> Queued (queue_held = 1, hold_reason = OutcomeUnknown)` AND inserts
        /// durable `thread_holds ('held_run:<run_id>')` + opens `attention_items` (DEF-01).
        hold_for_review: bool,
        enqueue_checkpoint: bool,
    },
}

/// Per-unit outcome returned by `WriteReq.CommitProviderBatch` (B10).
@derive(Eq, Show)
pub enum ProviderBatchUnitResult {
    Applied {
        last_sequence: Sequence,
        events: Vec<DomainEvent>,
        woken_lanes: Vec<EffectLane>,
    },
    StaleSkipped {
        reason: str,
    },
    Failed {
        code: str,
        message: str,
    },
}

/// Outcome submitted by a lane worker to `WriteReq.SettleEffect` (B10).
@derive(Eq, Show)
pub enum EffectSettlement {
    Completed,
    /// Marks `runtime_requests.answer_delivery = 'delivered'` and resolves the attention item (DEF-09).
    RuntimeRequestDelivered {
        request_id: RequestId,
    },
    /// Domain payload for `CheckpointCapture` success: inserts `checkpoints` (with overlap spans), clears `awaiting_checkpoint_capture = 0`, drains queue.
    CheckpointCaptured {
        run_id: RunId,
        checkpoint: CheckpointRef,
        phase: str,
        head_oid: Option<str>,
        branch_name: Option<str>,
    },
    /// Domain payload for `IsolationPrepare` success: marks `isolation_workspaces.status = 'ready'` & `obligations.state = 'held'`.
    IsolationPrepared {
        workspace_id: WorkspaceId,
        obligation_id: ObligationId,
        handle: IsolationHandle,
    },
    /// Domain payload for `ObligationUndo` settlement (`undone` or `stuck`).
    ObligationUndone {
        obligation_id: ObligationId,
        stuck_reason: Option<str>,
    },
    /// Domain payload for `HostCheckRun` completion: inserts `check_receipts` (`ObservedByRuntime`) and updates `review_gates` (`F-06`).
    HostCheckRecorded {
        task_id: TaskId,
        check_id: str,
        subject_ref: str,
        verdict: CheckVerdict,
        exit_code: Option<i64>,
        output_tail: Option<str>,
    },
    /// Domain payload for `ThreadTitleGenerate` success: updates `threads.title` + `thread_search_docs`/`thread_search_fts`.
    ThreadTitleGenerated {
        thread_id: ThreadId,
        title: str,
    },
    Retry {
        next_at_ms: EpochMs,
        last_error: str,
    },
    /// Triggers atomic per-`EffectKind` terminal failure settlement (§5.4) in the same TX.
    Failed {
        failure_class: str, // transient_exhausted | refused | undecodable | crash_loop
        code: str,
        message: str,
    },
}

/// Result of `WriteReq.SettleEffect` (S6-10: carries `woken_lanes` for newly unblocked heads).
@derive(Eq, Show)
pub enum SettleEffectResult {
    Settled {
        events: Vec<DomainEvent>,
        woken_lanes: Vec<EffectLane>,
    },
    AlreadyCancelled,
    AlreadySettled,
}

/// Structured audit report returned by `WriteReq.RunStartupRecovery` (B10).
@derive(Eq, Show, std.Json)
pub struct StartupRecoveryReport {
    pub was_clean_shutdown: bool,
    pub automation_paused: bool,
    pub log_run_id: str,
    pub cancelled_process_bound: u64,
    pub requeued_replay_safe: u64,
    pub crash_looped_effects: u64,
    pub expired_ephemeral_requests: u64,
    pub downgraded_user_questions: u64,
    pub undeliverable_answers: u64,
    pub upgraded_wait_tasks: u64,
    pub cleared_process_holds: u64,
    pub invalidated_compactions: u64,
    pub uncertain_transfers: u64,
    pub restarted_runs: u64,
    pub continued_runs: u64,
    pub held_runs: u64,
    pub failed_runs: u64,
    pub rearmed_usage_limit_threads: u64,
}

@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum WalCheckpointMode {
    Passive,
    Full,
    Truncate,
}

/// Closed maintenance operations executed on `StoreWriter` (B10).
@derive(Eq, Show)
pub enum MaintenanceOp {
    WalCheckpoint { mode: WalCheckpointMode },
    /// Persists `event_log_pruned_through` BEFORE deleting `<= max_rows` rows.
    PruneEvents { through_sequence: Sequence, max_rows: u32 },
    /// Deletes `completed`/`cancelled` AND operator-dismissed (`resolved_at IS NOT NULL`) outbox rows (FK-safe).
    PruneSettledOutbox { completed_before_ms: EpochMs },
    /// Clamps ONLY retry-backoff `effect_outbox.available_at` after backward clock jump (NEVER `due_timers`/`durable_waits`; DEF-15).
    RescheduleAfterClockSetback { max_backoff_ms: i64 },
    /// Persists `orch_meta.last_clean_shutdown_at`, refunds in-flight `REPLAY_SAFE` claim attempts, and marks resend runs.
    RecordCleanShutdown,
    /// Executes FK-safe purge of a `Deleted` thread skipping `thread_history_members`-pinned runs (DEF-12, S6-12).
    PurgeDeletedThread { thread_id: ThreadId },
    /// Deletes unpinned non-head artifact versions older than cutoff, then orphaned blobs > 1 h old (R22 §3.4).
    PruneUnpinnedArtifacts { versions_before_ms: EpochMs, blobs_before_ms: EpochMs },
}

/// Result of `WriteReq.RunMaintenance` (B10).
@derive(Eq, Show)
pub enum MaintenanceResult {
    WalCheckpointed { frames_before: i64, frames_after: i64 },
    EventsPruned { deleted_rows: u64, pruned_through: Sequence },
    OutboxPruned { deleted_rows: u64 },
    ClockSetbackClamped { updated_rows: u64 },
    CleanShutdownRecorded { marked_resend_runs: u64 },
    ThreadPurged { thread_id: ThreadId, deferred_pinned_runs: u64 },
    ArtifactsPruned { deleted_versions: u64, deleted_blobs: u64 },
}

/// Closed read query set for `StoreReaderPool` and `StorePort` (fixes DEF-18 / D9, R20, R21, R22).
@derive(Eq, Show)
pub enum StoreReadReq {
    GetThreadSnapshot { thread_id: ThreadId, max_items: u32 },
    /// Keyset-paged list of threads per project/status (DEF-18 / D9).
    ListThreads { project_id: ProjectId, status: Option<ThreadStatus>, after_cursor: Option<str>, limit: u32 },
    /// Two-step fork-aware history paging (`thread_history_members` -> `turn_items`, <0.1 ms; R22 §3.3).
    ThreadHistoryPage { thread_id: ThreadId, before_position: Option<i64>, limit_items: u32, limit_bytes: u64 },
    GetRun { run_id: RunId },
    GetTask { task_id: TaskId },
    ListTasks { parent_thread_id: ThreadId, spawn_group_id: Option<SpawnGroupId>, limit: u32 },
    GetSpawnGroup { spawn_group_id: SpawnGroupId },
    ListPendingRequests { thread_id: ThreadId, include_descendants: bool },
    /// Fleet/project-wide durable attention inbox keyset page (R20 §3.1).
    ListAttention { project_id: Option<ProjectId>, state: Option<str>, after_cursor: Option<str>, limit: u32 },
    /// Operator dead-letter triage queue (R16 P4).
    ListFailedEffects { include_dismissed: bool, limit: u32 },
    ListArtifacts { scope_kind: ArtifactScopeKind, scope_id: str, since_seq: Option<Sequence>, limit: u32 },
    ReadArtifactVersion { artifact_id: ArtifactId, version: i64 },
    GetReceipt { command_id: CommandId },
    SearchThreads { fts_query: str, limit: u32 },
    NextDueTimestamp,
    EventsSince { after_sequence: Sequence, limit: u32 },
    /// Returns `event_log_runs` chain + `head` + `pruned_through` for `decide_resume` (DEF-10 / R21).
    GetLogRuns,
}

/// Narrow `StorePort` service enabling L2 `--engine vm` deterministic swarm tests over `StorePort.Model`
/// verified against `StorePort.Live` (`bsqlite`) via `verify.compare` (DEF-02 / R24 P1, App A #3 revision).
pub shareable service StorePort {
    fn write(req: WriteReq) -> () needs { std.tasks.Tasks }
    fn read(query: StoreReadReq) -> StoreReadResp fails { StoreError }
}

/// Closed read response union matching `StoreReadReq` (B10, D9).
@derive(Eq, Show)
pub enum StoreReadResp {
    ThreadSnapshot {
        snapshot_sequence: Sequence,
        thread: ThreadProjection,
        runs: Vec<RunProjection>,
        items: Vec<TurnItem>,
        tasks: Vec<DelegatedTaskProjection>,
        requests: Vec<RuntimeRequestProjection>,
    },
    ThreadList { threads: Vec<ThreadProjection>, next_cursor: Option<str> },
    HistoryPage { items: Vec<TurnItem>, next_before_position: Option<i64>, truncated: bool },
    Run(Option<RunProjection>),
    Task(Option<DelegatedTaskProjection>),
    TaskList(Vec<DelegatedTaskProjection>),
    SpawnGroup(Option<str>),
    PendingRequests(Vec<RuntimeRequestProjection>),
    AttentionPage { items: Vec<str>, next_cursor: Option<str> },
    FailedEffects(Vec<EffectOutboxEntry>),
    ArtifactRefs(Vec<ArtifactRef>),
    ArtifactBody { meta: ArtifactRef, body_utf8: str },
    Receipt(Option<CommandReceipt>),
    SearchResults(Vec<ThreadId>),
    NextDue(Option<EpochMs>),
    Events { pruned_through: Sequence, events: Vec<DomainEvent> },
    LogRuns { runs: Vec<LogRun>, head: Sequence, pruned_through: Sequence },
}

/// Closed request union for the single-owner `StoreWriter` task (zero capturing closures, B10).
/// Every write path in the orchestrator maps 1-to-1 to a variant below with explicit SQLite CAS preconditions.
pub enum WriteReq {
    /// Under-lock command execution: (1) receipt lookup + semantic `payload_hash` check,
    /// (2) `AuthContext`/Linear `HumanAuthority` (consumed on every path including `Duplicate`,
    /// verifying `redeemed.device_id == caller.device_id()`; `F-02`)/mode/ceiling/budget/fan-out/stop/isolation-kind/schema gates,
    /// (3) 5-artifact atomic TX under `PRAGMA synchronous = FULL`.
    CommitCommand {
        caller: AuthContext,
        human_auth: Option<HumanAuthority>,
        cmd: Command,
        payload_hash: str,
        now_ms: EpochMs,
        reply: std.sync.Sink<Result<CommitOutcome, StoreError>>,
    },
    /// Durable prompt-dispatch barrier executed under `PRAGMA synchronous = FULL` strictly BEFORE
    /// prompt bytes cross to the provider (`F-01` Clause 1).
    /// Clause 1 Precondition (checked inside the same TX): `run.status == Starting && run.queue_held == 0
    /// && runs.active_attempt_id == attempt_id && provider_turn_attempts.prompt_dispatched_at IS NULL`.
    /// If any part fails (including a fresh request finding `prompt_dispatched_at IS NOT NULL`),
    /// replies `Err(StoreError)` and mints nothing — guaranteeing at most ONE `BarrierReceipt` per `attempt_id`.
    RecordPromptDispatched {
        claimed: ClaimedRun,
        now_ms: EpochMs,
        reply: std.sync.Sink<Result<BarrierReceipt, StoreError>>,
    },
    /// Coalesced provider streaming/attempt/tool/usage/native-child/finalization batch (up to 64 units, rolling SAVEPOINT).
    CommitProviderBatch {
        units: Vec<ProviderBatchUnit>,
        now_ms: EpochMs,
        reply: std.sync.Sink<Result<Vec<ProviderBatchUnitResult>, StoreError>>,
    },
    /// Outbox claim per `admission_class` in reserve order (B8), increments `attempt_count += 1` (DEF-16),
    /// stamps `claim_token` (S6-1), and refreshes `effect_runnable_heads`.
    ClaimEffects {
        lane: EffectLane,
        admission_class: AdmissionClass,
        deleted_thread_cleanup: bool,
        limit: u32,
        claim_token: str,
        now_ms: EpochMs,
        quota_filter: Option<QuotaFilter>,
        reply: std.sync.Sink<Result<Vec<EffectOutboxEntry>, StoreError>>,
    },
    /// Settle an executed effect, verifying DB row is `running`, executing atomic domain settlement (§5.4),
    /// refreshing `effect_runnable_heads`, and returning `woken_lanes` (S6-10).
    SettleEffect {
        effect_id: EffectId,
        outcome: EffectSettlement,
        now_ms: EpochMs,
        reply: std.sync.Sink<Result<SettleEffectResult, StoreError>>,
    },
    /// Cohort claim (3 rules, §6.3) gated by `spawn_groups` join status (`satisfied`/`unsatisfiable`/`expired`)
    /// and 4,000-token wake budget + >8 KiB artifact spill (I-15).
    RecordCohortClaim {
        parent_thread_id: ThreadId,
        parent_run_id: RunId,
        task_ids: Vec<TaskId>,
        wake_run_id: RunId,
        wake_message_id: MessageId,
        now_ms: EpochMs,
        reply: std.sync.Sink<Result<Vec<DomainEvent>, StoreError>>,
    },
    /// Task acknowledgement (fixes DEF-18 / D13): accepts `Pending` (inline `mode: "wait"`), `Claimed`, or
    /// `Delivered` (via `task_status`) with generation CAS; recomputes `work_state`.
    AcknowledgeTask {
        task_id: TaskId,
        expected_generation: Option<i64>,
        allow_claimed_or_delivered: bool,
        now_ms: EpochMs,
        reply: std.sync.Sink<Result<bool, StoreError>>,
    },
    /// Cohort wake failure/unread-steer recovery (§6.3): reverts `Claimed -> Pending` matching `delivery_generation`.
    RevertCohortClaim {
        parent_thread_id: ThreadId,
        parent_run_id: RunId,
        delivery_generation: i64,
        now_ms: EpochMs,
        reply: std.sync.Sink<Result<Vec<DomainEvent>, StoreError>>,
    },
    /// Upgrade `completion_wake = Always` on `mode: "wait"` timeout/cancel/startup.
    UpgradeCompletionWake {
        task_id: TaskId,
        now_ms: EpochMs,
        reply: std.sync.Sink<Result<Vec<DomainEvent>, StoreError>>,
    },
    /// Escalates a pending child `UserQuestion` (`RuntimeRequestKind.UserQuestion` ONLY) to parent thread (§6.7).
    EscalateUserQuestion {
        parent_thread_id: ThreadId,
        task_id: TaskId,
        request_id: RequestId,
        now_ms: EpochMs,
        reply: std.sync.Sink<Result<Vec<DomainEvent>, StoreError>>,
    },
    /// Due usage-limit auto-resume dispatch (§8.2): enforces budget gate (R25 C4) and `MAX_USAGE_LIMIT_CHAINS = 5`,
    /// clears `usage_limit_resume_at = NULL`, enqueues linked continuation run keeping `work_state = Working` (B6).
    DispatchDueUsageLimit {
        thread_id: ThreadId,
        continuation_run_id: RunId,
        now_ms: EpochMs,
        reply: std.sync.Sink<Result<Vec<DomainEvent>, StoreError>>,
    },
    /// Fires due `durable_waits`, `spawn_groups` deadlines, `decision_gates` expiries, `attention_items` snoozes/notifies,
    /// `budget_scopes` deadlines, and generic `due_timers` (emitting `timer.fired` for I-16 extensions; paged <= 32).
    FireDueTimersAndWaits {
        now_ms: EpochMs,
        limit: u32,
        reply: std.sync.Sink<Result<Vec<DomainEvent>, StoreError>>,
    },
    /// Manage durable/process-bound completion holds (I-16 extensions, native subagents, held runs).
    ManageThreadHold {
        thread_id: ThreadId,
        holder: str,
        hold_class: str,
        run_id: Option<RunId>,
        expires_at: Option<EpochMs>,
        release: bool,
        now_ms: EpochMs,
        reply: std.sync.Sink<Result<Vec<DomainEvent>, StoreError>>,
    },
    /// Mint linear `StepPermit` post-COMMIT for an `obligations` row (`intended` -> work -> `held`/`undone`/`stuck`, R16 P1).
    MintObligationPermit {
        obligation_id: ObligationId,
        now_ms: EpochMs,
        reply: std.sync.Sink<Result<StepPermit, StoreError>>,
    },
    /// Abort saga scope: flips live `obligations` to `undoing` and enqueues `ObligationUndo` in reverse ordinal order.
    AbortObligationScope {
        scope_id: str,
        now_ms: EpochMs,
        reply: std.sync.Sink<Result<Vec<DomainEvent>, StoreError>>,
    },
    /// Unified context transfer ledger transitions (`context_transfers`, DEF-11 / I-15).
    /// `BeginTransferDelivery` enforces SQL guard `status = 'pending' OR (status = 'uncertain' AND delivery_native_ref <> ?)`!
    BeginTransferDelivery {
        transfer_id: TransferId,
        attempt_id: AttemptId,
        delivery_native_ref: str,
        now_ms: EpochMs,
        reply: std.sync.Sink<Result<bool, StoreError>>,
    },
    MarkTransferUncertain {
        transfer_id: TransferId,
        failure_code: Option<str>,
        now_ms: EpochMs,
        reply: std.sync.Sink<Result<Vec<DomainEvent>, StoreError>>,
    },
    /// 3-tier cache-aware compaction job transitions (`compaction_jobs`, R22 P4).
    BeginCompaction {
        compaction_id: CompactionId,
        thread_id: ThreadId,
        tier: str,
        through_run_id: RunId,
        boot_id: str,
        now_ms: EpochMs,
        reply: std.sync.Sink<Result<bool, StoreError>>,
    },
    ApplyCompaction {
        compaction_id: CompactionId,
        expected_context_epoch: i64,
        boundary_item_id: TurnItemId,
        summary_text: str,
        tokens_before: Option<i64>,
        tokens_after: Option<i64>,
        native_cut_ref: Option<str>,
        now_ms: EpochMs,
        reply: std.sync.Sink<Result<Vec<DomainEvent>, StoreError>>,
    },
    FailCompaction {
        compaction_id: CompactionId,
        failure_code: str,
        now_ms: EpochMs,
        reply: std.sync.Sink<Result<Vec<DomainEvent>, StoreError>>,
    },
    /// Remote child intent/observation/owed-stop transitions (`remote_children`, I-13, R21 P3).
    UpdateRemoteChild {
        task_id: TaskId,
        new_state: str,
        sent_peer_cursor: Option<StreamCursor>,
        remote_thread_id: Option<str>,
        remote_run_id: Option<str>,
        observed_cursor: Option<StreamCursor>,
        confirmed_stop_gen: Option<i64>,
        terminal_outcome_json: Option<str>,
        now_ms: EpochMs,
        reply: std.sync.Sink<Result<Vec<DomainEvent>, StoreError>>,
    },
    /// Startup ordered recovery step (§8.1).
    RunStartupRecovery {
        boot_id: str,
        now_ms: EpochMs,
        reply: std.sync.Sink<Result<StartupRecoveryReport, StoreError>>,
    },
    /// Housekeeping maintenance: WAL checkpoint, event/outbox/artifact pruning, clock-setback clamp, thread purge.
    RunMaintenance {
        op: MaintenanceOp,
        now_ms: EpochMs,
        reply: std.sync.Sink<Result<MaintenanceResult, StoreError>>,
    },
    /// Single-handle read path (used in `:memory:` tests).
    ReadOnWriter {
        query: StoreReadReq,
        reply: std.sync.Sink<Result<StoreReadResp, StoreError>>,
    },
}
```

**Canonical `payload_hash` Rule (P2-15):**
`payload_hash` is computed as SHA-256 over the canonical JSON encoding of **caller-supplied semantic fields ONLY**—explicitly **excluding freshly generated output IDs** (`task_id`, `child_thread_id`, `child_run_id`, and generated `run_id` on `SubmitMessage`/`CreateThread`). Consequently, when a caller retries `delegate_task` with the same `client_request_id` and identical semantic inputs (even if the retry generated fresh candidate `task_id` / `child_thread_id` / `child_run_id` values), `payload_hash` matches the stored receipt and `CommitCommand` returns `CommitOutcome.Duplicate` with the original persisted `TaskId` and `child_thread_id` rather than a false `Conflict`. Conversely, changing any semantic field (prompt, role, mode, isolation, target model, output schema) changes `payload_hash` and returns `CommitOutcome.Conflict`.

**Layering of Registered Extension Kinds (S6-7, `F-04`):**
`StoreWriter` lives in `orch.store` (below `orch.runtime`) and must **never** call up into `IsolationProvider` or `CheckpointProvider` or import `orch.runtime.OrchestratorConfig`. Instead, `orch.runtime` copies `registered_isolation_kinds: Vec<IsolationKind>`, `registered_checkpoint_kinds: Vec<CheckpointProviderKind>`, and `registered_ext_effect_kinds: Vec<str>` directly into `StoreWriter`'s own start parameters as plain `orch.core` data so under-lock validation stays strictly inside `orch.store`.

**Exact `CommitCommand` Execution Sequence (Strictly Under Thread Lock):**
1. **Receipt Lookup FIRST (`T3/Orchestrator.ts:20610-20625`):**
   Query `command_receipts` by `command_id` **before** running mode/fan-out/question/stop gates.
   - If a receipt exists and `existing.payload_hash == incoming.payload_hash` → immediately return `CommitOutcome.Duplicate { existing }` (so retrying an already-accepted `delegate_task` never fails if the fan-out cap is now full or mode narrowed).
   - If a receipt exists and `existing.payload_hash != incoming.payload_hash` → return `CommitOutcome.Conflict` (refusing conflicting reuse of a `client_request_id`).
2. **Under-Lock Authorization, Budget & Domain Gates (`AuthContext`, Linear `HumanAuthority`, Mode/Capability Ceilings, Budgets, Queue Caps, Depth/Fan-Out, Stop Marks, Schema Validation):**
   Validate `caller: AuthContext`, `HumanAuthority` (for human-only commands), mode & `CapabilityProfile` narrowing, `automation_paused` (refuses unattended launches), `budget_scopes` latch/headroom/lifetime-spawn limits, queue-size caps (refusing with `QueueFull` — never evicting, R08 P6), stop marks on caller/ancestors, `registered_isolation_kinds` / `registered_checkpoint_kinds` / `registered_ext_effect_kinds`, and `output_schema_json` keyword/cycle/size limits.
   - **Principal-Gated Stop Clearing & Global `stop_seq` (DEF-07, DEF-08):** ONLY **`Principal.Human`** (`SubmitMessage`, `ReleaseHeldRun`) OR an authorized parent follow-up (`DelegateTask { reuse_child_thread_id }`) may clear `threads.stop_requested = 0` when **no ancestor** has `stop_requested = 1`. `Principal.System` (schedules/heartbeats) and `Principal.Peer` are **refused** while `stop_requested = 1`! Clearing `stop_requested` atomically increments `threads.stop_epoch += 1` AND stamps `runs.created_at_stop_epoch = threads.stop_epoch` AND `runs.created_at_stop_seq = event.sequence` (the global monotonic event sequence, resolving DEF-07 across arbitrary descendant depths).
   - If any gate refuses, return `CommitOutcome.RejectedWithoutReceipt` without writing a receipt.
3. **5-Artifact Atomic Transaction (`db.transaction_immediate`):**
   - **3a. Reserve Receipt (`F-03` — binds mandatory `actor_kind`, `actor_id` using `DomainEvent`'s `Principal` mapping):**
     ```sql
     INSERT INTO command_receipts (
         command_id, command_type, thread_id, actor_kind, actor_id, payload_hash, status, result_sequence, created_at
     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'accepted', 0, ?7)
     ON CONFLICT(command_id) DO NOTHING
     RETURNING command_id;
     ```
     Executed via `Database.returning_params` (drains to `.Done` + finishes). If 0 rows returned (concurrent race), roll back and re-read receipt.
   - **3b. CAS Precondition & Stored-State-Wins Reads:**
     Execute `writeIfRunCurrent` / `writeIfProviderThreadOwner` / `guardPendingRequestCancellations` / `keepRecordedAnswer` / `keepNewerContextUsage` / `updateDelegatedCompletionOnly`.
   - **3c. Append Domain Events:**
     Insert each `DomainEvent` into `orchestration_events` (`RETURNING sequence` via `returning_params`), capturing `last_sequence`.
   - **3d. Mutate Authoritative Projections & Search Index (`orch.store.projections`):**
     Update `threads` (including `work_state`, `stop_requested`/`stop_epoch`, `latest_turn_ordinal`, `seen_sequence`, `queue_paused`, `progress_*`), `runs`, `thread_holds`, `provider_threads`, `provider_turn_attempts`, `turn_items`/`turn_item_chunks`, `native_child_runs`, `spawn_groups`, `delegated_tasks`, `durable_waits`/`durable_signals`, `decision_gates`, `due_timers`, `runtime_requests`, `attention_items`, `approval_decisions`, `check_receipts`, `review_gates`, `budget_scopes`, `isolation_workspaces`, `obligations`, `resource_leases`, `artifacts`/`artifact_versions`/`artifact_pins`, `context_transfers`, `thread_context_state`, `compaction_jobs`, `checkpoints`, `remote_children`, and when title/summary changes: ensure a `thread_search_docs(doc_id, thread_id)` row exists, delete the prior `thread_search_fts` row at `rowid = doc_id`, and insert the updated tokenized row at `rowid = doc_id`.
   - **3e. Cancel Unsettled Outbox Effects, Enqueue New Effects & Refresh `effect_runnable_heads`:**
     - Run targeted `UPDATE effect_outbox SET status = 'cancelled', completed_at = ?1 WHERE ... AND status IN ('pending', 'running')`.
     - Insert new `effect_outbox` rows (populating `admission_class`, `provider_instance_id`, `model`) using the **exact partial-index conflict target** required by `bsqlite/write/upsert.blood:243,288`:
       ```sql
       INSERT INTO effect_outbox (...) VALUES (...)
       ON CONFLICT(dedupe_key) WHERE dedupe_key IS NOT NULL AND status IN ('pending', 'running') DO NOTHING;
       ```
       *(Never bare `ON CONFLICT DO NOTHING` — any `seq_order` or PK conflict must fail and roll back the transaction!)*
     - Refresh `effect_runnable_heads`:
       - For every affected `thread_id IS NOT NULL`: recompute runnable heads for that thread (checking ALL `running` rows and earlier `pending` rows via `can_bypass`), recording every lane whose runnable head set gained a new entry in `woken_lanes`.
       - For every threadless effect (`thread_id IS NULL`, S6-9): insert directly into `effect_runnable_heads` on enqueue (`admission_class = 'other'`), delete directly by `effect_id` on claim/cancel/settle, and add its lane to `woken_lanes`.
     - Finalize `command_receipts` (`UPDATE command_receipts SET result_sequence = ?1, result_json = ?2 WHERE command_id = ?3`).
4. **Ordered Post-Commit Publish & Cross-Lane Wakes (Zero Extra Lock; S6-10):**
   Because `StoreWriter` is the **sole** writer task, commits are inherently serialized in exact `sequence` order—no separate `publish_lane` mutex is needed. Immediately after `COMMIT` succeeds (still on the `StoreWriter` task, inside a non-blocking `defer`/uninterruptible publish step), `StoreWriter` pushes `events` in exact `sequence` order to `LiveStreamHub` via non-blocking `try_send` (marking overflowing subscribers `NeedsResync`) and signals every lane in `woken_lanes` (for **both** `CommitCommand`, `CommitProviderBatch`, AND `SettleEffect` whenever head recomputation promotes newly runnable heads, including cross-lane unblocks!) via each lane's repeatable cap-1 `std.sync.Channel<()>` (`try_send(())`, ignoring `.Err(.Full { .. })`).

#### Ambiguous `COMMIT`, Poisoned Pager & Per-`WriteReq` Re-Read Recovery Protocol (`bsqlite/README.md:38`, `database.blood:222`, S6-1)

- **Ambiguous `COMMIT` or `db.is_poisoned()`:** If `COMMIT` fails or `db.is_poisoned()` becomes `true`:
  1. **Do NOT publish** events or wake lanes.
  2. Finish/release any open statements and close the poisoned RW `Database` handle via `Database.close`.
  3. Reopen a fresh RW handle via `Database.open_writer_with_key(path, scratch, sip_key)`.
  4. Execute the **per-`WriteReq` durable re-read rule** below (rebuilding in-memory `last_sequence` and waking affected lanes whenever the commit actually became durable):

  | `WriteReq` Variant | Post-Reopen Durable Re-Read Rule |
  |---|---|
  | `CommitCommand` | Re-read `command_receipts` by `command_id`. Present → durable (`Committed`/`Duplicate` from receipt + wake lanes); absent → return `StoreError`. |
  | `RecordPromptDispatched` | Re-read `provider_turn_attempts.prompt_dispatched_at` by `attempt_id` (`F-01` Clause 2). Non-null → this request's commit landed (Clause 1 proved it was null inside the TX and `StoreWriter` is sole writer): mint and return `Ok(BarrierReceipt)`. Null → return `Err(StoreError)` (safe to abort before writing bytes to provider). |
  | `CommitProviderBatch` | Re-read each unit's target row (`attempt_id`, `turn_item_chunks`, `run.status`, `request_id`) and report `Applied` vs `Failed` per unit so caller never double-applies. |
  | `ClaimEffects` | Query `effect_outbox INDEXED BY idx_effect_outbox_claim_token WHERE claim_token = ?1 AND status = 'running'`. If rows exist, the claim **became durable** — return those claimed `EffectOutboxEntry` rows directly to the calling worker so zero rows are ever stranded in `running` without an owner! If 0 rows exist → return `StoreError`. |
  | `SettleEffect` | Re-read `effect_outbox.status` by `effect_id`. If already settled (`completed`/`failed`/`cancelled`) or `pending` with matching `attempt_count`/`available_at`, recompute `woken_lanes` and return `Settled`; if still `running`, return `StoreError` so worker retries settlement. |
  | `RecordCohortClaim`, `AcknowledgeTask`, `RevertCohortClaim`, `UpgradeCompletionWake`, `EscalateUserQuestion`, `DispatchDueUsageLimit`, `FireDueTimersAndWaits`, `ManageThreadHold`, `MintObligationPermit`, `AbortObligationScope`, `BeginTransferDelivery`, `MarkTransferUncertain`, `BeginCompaction`, `ApplyCompaction`, `FailCompaction`, `UpdateRemoteChild` | Re-read target primary-key row (`delegated_tasks`, `runs`, `runtime_requests`, `threads`, `thread_holds`, `durable_waits`, `due_timers`, `obligations`, `context_transfers`, `compaction_jobs`, `remote_children`) to check whether the target state/generation/timestamp is already durable; return idempotent success (or freshly minted linear `StepPermit` if durable in `intended`/`undoing`) if durable, else `StoreError`. |
  | `RunStartupRecovery`, `RunMaintenance` | Re-read `orch_meta` / target row counts; `RunStartupRecovery` is idempotent and safely re-runnable; `RunMaintenance` returns durable result or `StoreError`. |

- **Full-Disk / `Busy` Outbox Settlement Retry (`T3/EffectWorker.ts:840-846`):** If `SettleEffect` fails with `StoreError.Busy`, `StoreError.Full`, or `StoreError.Io` (disk full), the lane worker **must not** drop the settlement and leave the effect stuck in `status = 'running'`. It retries `SettleEffect` with bounded exponential backoff (`schedule`) until SQLite accepts the settlement or shutdown begins.

### 4.5 Event-Log Pruning, `PendingSettleScripts`, and Pure Deletion Planner

1. **Event-Log Pruning (`ProjectionMaintenance.ts:873-881`):**
   Inside `db.transaction_immediate`, `prune_events_through(cutoff_seq)`:
   - **First** updates `orch_meta` (`key = 'event_log_pruned_through', value_int = max(current, cutoff_seq)`).
   - **Second** deletes `DELETE FROM orchestration_events WHERE sequence <= ?1` (in bounded chunks of `<= 10_000` rows to keep WAL frames small).
   - Commits. Any client reconnecting with `cursor_seq < event_log_pruned_through` is deterministically forced to resync from an authoritative bounded snapshot.
2. **Receipt Retention, `failed` Outbox Retention & FK-Safe Purge Order (S6-12):**
   - **`command_receipts` are retained for the entire lifetime of their thread** (`T3/ProjectionMaintenance.ts:840`), purged only when the thread itself is purged by `DeletedThreadPurge`—never pruned by age.
   - **`failed` outbox rows are never auto-pruned** until operator-dismissed (`resolved_at IS NOT NULL`, DEF-16): outbox maintenance prunes only `(status IN ('completed', 'cancelled') OR (status = 'failed' AND resolved_at IS NOT NULL)) AND completed_at < ?cutoff`, preserving unresolved `failed` cleanup guards indefinitely until explicitly redriven (`RedriveEffect`) or dismissed (`DismissEffect`).
   - **Mandatory FK-Safe Deletion Order (`PRAGMA foreign_keys = ON`, DEF-12, S6-12):**
     - `PruneSettledOutbox` MUST delete from `effect_runnable_heads` **first** before deleting from `effect_outbox`.
     - `PurgeDeletedThread` refuses while the thread has any live or `stuck` `obligations` row (`state IN ('intended', 'held', 'undoing', 'stuck')`), preserves `budget_scopes`, `approval_decisions`, and owed `remote_children` rows (no FK to `threads`), **skips any `runs` row referenced by `thread_history_members` of an existing fork** (I-15 / DEF-12; when the last fork is later purged, it re-enqueues `DeletedThreadPurge` for the source thread), and deletes strictly in child-before-parent FK order (descendants bottom-up; `F-09`, `F-12`):
       1. `effect_runnable_heads` → `effect_outbox`
       2. Thread-owned `artifact_pins` (`holder_kind IN ('task_input', 'task_result', 'transfer', 'compaction', 'message')` referencing this thread's tasks/transfers/compactions/items) BEFORE deleting holder rows; then `turn_item_chunks` → `turn_items` (for unpinned runs only)
       3. `native_child_runs`, `check_receipts` (`WHERE task_id IN (SELECT task_id FROM delegated_tasks WHERE parent_thread_id = ?1)` — strictly before step 4!), `review_gates`, `attention_items`, `runtime_requests`, `decision_gates`, `durable_waits`, `durable_signals`, `due_timers` (for `thread_id`)
       4. `delegated_tasks` (no FK on `child_thread_id`, so child purge never deadlocks parent rows) → `spawn_groups`
       5. `provider_turn_attempts` → `provider_threads`
       6. Null cross-thread references `UPDATE context_transfers SET base_transfer_id = NULL WHERE base_transfer_id IN (SELECT transfer_id FROM context_transfers WHERE target_thread_id = ?1)`; then delete `compaction_jobs`, `thread_context_state`, `context_transfers`, `board_cursors`, `thread_holds`, `thread_history_members` (where `thread_id = ?`), `checkpoints`, `pending_settle_scripts`, `resource_leases`, `obligations` (only `undone`/`transferred`), `isolation_workspaces`, contentless `thread_search_fts` delete by `doc_id` → `thread_search_docs`
       7. unpinned `runs` → `command_receipts` (retained for `thread_id IS NULL` remote intake) → `threads` (when 0 pinned runs remain; `Forked` threads always have `parent_thread_id = NULL`).
   - **`EffectKind.ThreadArtifactsCleanup` Contract (`F-09`):** Enqueued (`deleted_thread_cleanup = 1`, `Housekeeping`) during thread deletion to reclaim thread-scoped `artifacts` (`scope_kind = 'thread' AND scope_id = thread_id`), their unpinned `artifact_versions`, and any resulting unreferenced `artifact_blobs` (`storage = 'file'` files unlinked off-lock after DB metadata removal). Runs strictly after `PurgeDeletedThread` removes thread-owned `artifact_pins`, so blobs still pinned by `root`/`project` scopes or live forks are never deleted.
3. **`PendingSettleScripts` & Pure `plan_thread_deletion` Contracts:**

```blood
namespace orch.core

@derive(Eq, Show)
pub struct ThreadTreeNode {
    pub thread_id: ThreadId,
    pub parent_thread_id: Option<ThreadId>,
    pub delegation_depth: u32,
    pub status: ThreadStatus,
    pub active_run_id: Option<RunId>,
    pub workspace_root: str,
    pub isolation_ref: Option<str>,
    pub pending_request_ids: Vec<RequestId>,
    pub pending_task_ids: Vec<TaskId>,
}

@derive(Eq, Show)
pub struct ThreadTreeSnapshot {
    pub root_target_thread_id: ThreadId,
    pub project_id: ProjectId,
    pub nodes: Vec<ThreadTreeNode>,
}

@derive(Eq, Show)
pub struct PlannedSettleScript {
    pub thread_id: ThreadId,
    pub workspace_root: str,
    pub isolation_ref: Option<str>,
    pub script_json: str,
}

@derive(Eq, Show)
pub struct PlannedCleanupEffect {
    pub kind: EffectKind,
    pub thread_id: ThreadId,
    pub deleted_thread_cleanup: bool,
    pub payload_json: str,
}

@derive(Eq, Show)
pub struct DeletionPlan {
    /// Bottom-up thread cancellation order (deepest descendants first, target last).
    pub cancel_order: Vec<ThreadId>,
    pub cancel_request_ids: Vec<RequestId>,
    pub dispose_task_ids: Vec<TaskId>,
    pub settle_scripts: Vec<PlannedSettleScript>,
    pub cleanup_effects: Vec<PlannedCleanupEffect>,
}

/// Pure `orch.core` deletion planner (zero DB, zero I/O).
pub fn plan_thread_deletion(tree: ThreadTreeSnapshot, delete_worktree: bool) -> DeletionPlan { ... }
```

### 4.6 Linear `Database` / `Statement` Topology, Memory Budget & Unified WAL Policy

- **Connection Topology & Memory Ceiling (`< 50 MB` Control-Plane RSS; DEF-05 / R24 §1.5):**
  - **File-backed (production & L3/L4 suites):** **1 RW `bsqlite.Database`** (`Database.open_writer_with_key(path, scratch, sip_key)`, **`PRAGMA cache_size = -4096`** = 4 MiB) owned solely by `StoreWriter`, plus **N (default 4) RO `bsqlite.Database`** connections (`Database.open_with_key(path, sip_key)`, **`PRAGMA cache_size = -2048`** = 2 MiB each) in `StoreReaderPool`. Measured RSS in R24: **20.3 MB** warm across 1 RW + 4 RO connections at `-2048` (vs 95.9 MB at `-16384`), keeping total control-plane memory well under the **50 MB** CI ceiling with 50 idle sessions. *(Note: external provider CLIs use ~160–190 MB RSS each; host admission caps must account for child process memory.)*
  - **L2 VM test profile:** Because `bsqlite` cannot execute under `blood test --engine vm` (DEF-02 / R24 P1), L2 seeded VM tests bind `StorePort.Model` (pure in-memory state machine), verified against `StorePort.Live` (`bsqlite`) by `verify.compare` (§10.1). Multi-connection reader-pool snapshot isolation and WAL power-cut sweeps run natively on `std.sim.SimDisk` (L3) and real files (L4).
- **Unified WAL Checkpoint Policy (262,144-frame cap):**
  1. On RW open, execute **`PRAGMA wal_autocheckpoint = 0`** to disable `bsqlite`'s built-in 1,000-frame in-commit checkpoint so hot write commits never stall on checkpoint I/O.
  2. Housekeeping schedules `PRAGMA wal_checkpoint(PASSIVE)` on `StoreWriter` every **256 write commits**, OR when `wal_frames >= 4_096`, OR after `30 s` idle.
  3. Emergency backstop: if `wal_frames >= 65_536` (25% of `bsqlite`'s 262,144-frame `Error.ResourceLimit` cap), `StoreReaderPool` installs a **fresh one-shot `std.sync.WaitFlag`** under the pool mutex to pause new read checkouts, waits for active readers to finish (`<= 50 ms`), runs `PRAGMA wal_checkpoint(FULL)` followed by `PRAGMA wal_checkpoint(TRUNCATE)`, then notifies and drops that epoch's `WaitFlag`.
- **Durability Summary (`PRAGMA synchronous`; DEF-05 / R24 P3):**
  - **Default for ALL acknowledged durable mutations: `PRAGMA synchronous = FULL`** (`CommitCommand`, `RecordPromptDispatched`, `ClaimEffects`, `SettleEffect`, `RecordCohortClaim`, `AcknowledgeTask`, `FireDueTimersAndWaits`, `BudgetScope` mutations, `Obligation` mutations, and non-delta `ProviderBatchUnit`s) — verified **0/32** power-cut commit losses on `SimDisk` (vs 25/32 under `NORMAL`).
  - **Streaming text-delta fast path: `PRAGMA synchronous = NORMAL`** is permitted **strictly** for pure `ProviderBatchUnit.AppendTextDelta` chunk-only batches (unless `strict_durability = true`, which keeps `FULL` everywhere).
- **Schema Compatibility Gate (`orch_meta.min_reader_version`, R03 §2.7):** Startup checks `binary_version >= min_reader_version` so additive migrations allow safe rollbacks while breaking migrations fail closed loudly.

---

## 5. Structured Concurrency, Effect Outbox Worker & Streaming

### 5.1 Nested `std.tasks.scope` Topology, `OrchestratorRuntime.run` & Cancellation Rules

In Blood `0.0.25`, `fork { ... }` requires a lexically enclosing `scope { ... }` block that joins its tasks on exit—a function cannot leave background tasks running after returning (`b2-proto/src/main.blood`, compiler-verified). Furthermore, `Channel.send`/`recv` inside a cancelled scope immediately return `ChannelClosed`, and `sleep`/`WaitFlag.wait_cancel` watch the calling task's **own scope chain**. Therefore, `OrchestratorRuntime` exposes a scoped callback entrypoint **`@inline OrchestratorRuntime.run(cfg) { rt => ... }`** hosting **four nested `scope { ... }` layers** from outermost to innermost (marking `run` `@inline` lets test closures use non-`Shareable` `std.test.Asserts` directly inside `body(rt)`):

```mermaid
flowchart TD
    S0["Scope 0 (Outermost — NEVER scope-cancelled during drain)<br/>StoreWriter Task (borrows scope-owned std.sync.Channel&lt;WriteReq&gt;, owns RW bsqlite.Database)"]
    S1["Scope 1 (Closed in defer after Scope 2 joins)<br/>ProviderCommitBatch Task (order-preserving coalescer)"]
    S2["Scope 2 (Closed in defer after Scope 3 joins)<br/>SessionSupervisor Task (owns ACP actor scope + ActorStart handoff channel)<br/>+ 4 Outbox Lane Worker Pools + LiveStreamHub + CommandOutputHub + RunExecution"]
    S3["Scope 3 (Innermost — ONLY scope cancelled on shutdown via scope3_cancel)<br/>DueHintScheduler + Idle Flush Timers + Live Stream Subscriber Pumps"]
    S0 --> S1 --> S2 --> S3
```

```blood
namespace orch.runtime

/// Top-level validated configuration (`@std.Json(deny_unknown_fields)`, B10).
/// Registered extension kinds are passed into `StoreWriter` as plain `orch.core` data (S6-7).
@derive(Eq, Show, std.Json)
@std.Json(deny_unknown_fields)
pub struct OrchestratorConfig {
    pub db_path: Option<str>,          // None = L2 StorePort.Model or ephemeral test profile
    pub strict_durability: bool,       // true = keep PRAGMA synchronous = FULL even on AppendTextDelta
    pub reader_pool_size: u32,         // default 4 (2 MiB cache each -> <50 MB total RSS; R24)
    pub shutdown_grace_ms: u64,        // default 5_000
    pub max_delegation_depth: u32,     // default 4
    pub max_children_per_parent: u32,  // default 32
    pub max_descendants_per_root: u32, // default 64
    pub max_queued_runs_per_thread: u32, // default 64 (refuse with QueueFull; NEVER evict; R08)
    pub default_root_budget: BudgetLimits, // MANDATORY defaults (I-14: turns, spawns, tool calls, wall ms)
    pub registered_isolation_kinds: Vec<IsolationKind>,
    pub registered_checkpoint_kinds: Vec<CheckpointProviderKind>,
    pub registered_ext_effect_kinds: Vec<str>, // explicit allow-list for EffectKind.Ext { name } (I-16)
    pub provider_instances: Vec<ProviderInstanceConfig>,
}

/// Compiler-verified Blood 0.0.25 runtime entrypoint (`b2-proto/src/main.blood`).
/// Hosts Scopes 0..3; fixed channels live in their owning scope and are borrowed
/// (`Shareable`) into `fork` jobs; each scope's `defer` drains inside-out on both
/// normal return and `?` error exits. `rt.shutdown(grace_ms)` ONLY signals.
@inline
pub fn OrchestratorRuntime.run<R>(
    cfg: OrchestratorConfig,
    sip_key: std.crypto.SipKey,
    body: |RuntimeHandle| -> R from { body } fails E,
) -> R needs { std.tasks.Tasks, std.sys.Clock, std.sys.Fs, std.sys.Random } fails E {
    // Scope 0 (StoreWriter) -> Scope 1 (ProviderCommitBatch) -> Scope 2 (SessionSupervisor +
    // 4 Lane Workers) -> Scope 3 (run_scope3_pollers watching `scope3_cancel`).
    // Every linear task and channel is drained in reverse scope order inside `defer` blocks.
    ...
}

/// Signals shutdown ONLY (never joins inline; `OrchestratorRuntime.run` drains Scopes 3 -> 2 -> 1 -> 0).
pub fn RuntimeHandle.shutdown(rt: RuntimeHandle, grace_ms: u64) {
    std.sync.Shared.with_mutex(rt.shutdown_ctl) { mut s =>
        s.requested = true
        s.grace_ms = grace_ms
    }
    std.tasks.CancelSource.cancel(rt.scope3_cancel)
}
```

**Critical Blood `0.0.25` Concurrency & Wake Laws (Compiler-Verified against `427981f4`):**
1. **`std.sync.WaitFlag` is a sticky one-shot (`std/sync/wait_flag.blood`):** Once `notify_all()` sets its bit, it can **never** be reset, and a set flag wins over both scope cancellation and elapsed timeout. Therefore `WaitFlag` is used **exclusively** for true one-shots:
   - one newly allocated `WaitFlag` per waiter node in the keyed lock wait queue (§5.2),
   - one newly allocated `WaitFlag` per `delegate_task(mode: Wait)` call (§6.4),
   - one newly allocated `WaitFlag` per `StoreReaderPool` checkpoint pause epoch (§4.6).
2. **Repeatable wakes & chained lane wakes use cap-1 `std.sync.Channel<()>` (S6-10):** Outbox lane wakes and `DueHintScheduler` wakes signal via `wake_ch.try_send(())` (ignoring `.Err(.Full { .. })`) and sleep via `wake_ch.recv()` or `wake_ch.recv_timeout(timeout_ns)`. Because a single cap-1 token wakes one waiting worker, every lane uses **chained wakes**: whenever a worker wakes and claims `k > 0` effects from `StoreWriter`, it immediately re-signals `wake_ch.try_send(())` before executing so another idle worker in the same lane pool can claim any remaining runnable heads concurrently. Likewise, `StoreWriter` signals every lane in `SettleEffectResult.woken_lanes` post-commit whenever settling an effect unblocks same-lane or cross-lane heads.
3. **Typed per-effect cooperative cancellation via `race` (Compiler-Verified, B2):**
   Because `sleep`/`Channel` watch the calling task's scope chain rather than an external `CancelSource`, and `CancelSource.token(s)` borrows `from { s }`, each worker registers its effect in `InFlightEffects` (receiving an owned `worker_src = CancelSource.share(src)`), closes `worker_src` and unregisters in `defer`, and races a typed `EffectRace` enum:
   ```blood
   @derive(Eq, Show)
   pub enum EffectRace {
       Finished(EffectSettlement),
       Cancelled,
   }

   pub fn run_cancellable_effect(
       registry: view std.sync.Shared<std.sync.Mutex<InFlightEffects>>,
       entry: EffectOutboxEntry,
   ) -> EffectRace needs { std.tasks.Tasks } {
       let eid = entry.id.clone()
       let worker_src = std.sync.Shared.with_mutex(registry) { mut reg =>
           reg.register(eid.clone())
       }
       defer {
           std.tasks.CancelSource.close(move worker_src)
           std.sync.Shared.with_mutex(registry) { mut reg =>
               reg.unregister(eid.clone())
           }
       }
       let cancel_tok = worker_src.token()
       let outcome: EffectRace = race {
           EffectRace.Finished(execute_effect_body(entry)),
           {
               cancel_tok.wait()
               EffectRace.Cancelled
           },
       }
       outcome
   }
   ```
   Cancelling the stored `CancelSource` wakes `cancel_tok.wait()`, cancels and joins `execute_effect_body`, and returns `EffectRace.Cancelled` unambiguously distinct from `EffectRace.Finished(settlement)`.
4. **Channel borrowing & linear handoff across `fork`:** Fixed channels (`write_ch`, `batch_ch`, `sup_ch`, `lane_wake_ch`, `due_wake_ch`) live in their enclosing scope and are borrowed (`Shareable`) into `fork` jobs. Dynamically spawned tasks (e.g. ACP session actors inside `SessionSupervisor`) receive linear per-task state (`cmd_ch`, `priority`) over a scope-lived `start_ch: std.sync.Channel<ActorStart>` handoff channel rather than capturing loop-local variables.
5. **`Semaphore.acquire` and `Latch.wait` are never used for cancellable waits:** Lane soft/hard slot bounding uses an in-mutex counter plus per-waiter one-shot `WaitFlag` (`wait_cancel`) or `Channel<()>` notifications.
6. **Verified Blood `0.0.25` Channel & Fan-Out Laws (R23/R24):**
   - **Always pass explicit `cap > 0` to `std.sync.Channel.new(cap)`:** `Channel.new(0)` allocates an **unbounded** channel in Blood `0.0.25` (not a rendezvous channel!), violating backpressure bounds.
   - **Dynamic fan-out uses plain `fork` into `Vec.new_linear()` — NEVER `for_n_*`:** `std.tasks.for_n_*` hard-caps at `64` items and aborts on `> 64`; lane worker loops, 64-descendant fan-outs, and `SessionSupervisor` actor pools always use plain `fork` inside `scope { ... }` storing linear `Task` handles in `Vec.new_linear()`.

### 5.2 Strict Non-Reentrant Lock Hierarchy & Compile-Time Linear Lock Witnesses (I-3, R23 P2)

All mutations that coordinate across threads acquire locks in the following **strict total order** (`Orchestrator.ts:21006-21148`, `ThreadCommandExecutor.ts:8-32`, `KeyedLock.ts:17-53`):

```
Rank 0: deletionLock(root_or_target_thread_id)
Rank 1: messageIntakeLock(thread_id)
Rank 2: threadLock(ancestor_thread_id)   -- strictly shallower delegation_depth first
Rank 3: threadLock(descendant_thread_id) -- strictly deeper delegation_depth next
```

**Enforcement Rules (Compile-Time + Runtime, `N-01`):**
1. **Linear Lock Witnesses (`NoLocks` / `ThreadHeld` / `DescendantHeld`, `N-01`, R23 P2):**
   ```blood
   namespace orch.runtime

   pub linear struct NoLocks        { priv _seal: u8 }
   pub linear struct ThreadHeld     { priv thread_id: ThreadId, priv depth: u32 }
   pub linear struct DescendantHeld { priv child_id: ThreadId, priv depth: u32 }

   pub fn lock_thread(move n: NoLocks, thread_id: ThreadId, depth: u32) -> ThreadHeld { ... }
   pub fn unlock_thread(move h: ThreadHeld) -> NoLocks { ... }
   /// Acquires a child/descendant lock while holding `h`; runtime rank check asserts `child_depth > h.depth`
   /// (or equal-depth lexicographic `child_id > h.thread_id`), failing with `LockRankViolation` otherwise.
   pub fn lock_descendant(h: ThreadHeld, child_id: ThreadId, child_depth: u32) -> DescendantHeld { ... }
   pub fn unlock_descendant(move c: DescendantHeld) { ... }
   ```
   - **What is compile-time:** Code holding only a `ThreadHeld` no longer possesses `NoLocks` and therefore **cannot** call `lock_thread` to start a root-level acquisition (`use_after_move` / missing `NoLocks` token at compile time). Helpers that require a held thread lock simply borrow `h: ThreadHeld` (default borrow in Blood `0.0.25` — never `view _h:`).
   - **What is runtime:** Depth ordering inside `lock_descendant` and dynamic mutex order across all threads are enforced by runtime `LockRankViolation` assertions and `BLOOD_RT_LOCKDEP=1` CI runs (§10.1).
2. **Depth-Ordered Multi-Thread Locking & Lateral 1-Lock Rule (R17 T-1):** Whenever a core command needs two thread locks (e.g. `DelegateTask` or `CancelDelegatedTask`), it acquires `parent_thread_id` via `lock_thread` and `child_thread_id` via `lock_descendant`. **Lateral extensions (`orch.teams` / `orch.panels`) NEVER hold two sibling thread locks simultaneously**—every cross-thread write commits via `StoreWriter` one thread/scope at a time.
3. **Background Child→Parent Reactions Release Child Lock FIRST (`Orchestrator.ts:21351-21354`):**
   When a child run finishes, escalates a question, or cancels, its worker **releases `threadLock(child_thread_id)` via `unlock_thread(move h) -> NoLocks`** before acquiring `threadLock(parent_thread_id)`. Because the parent reaction re-reads durable child projections inside its transaction, releasing early is race-safe and eliminates all parent↔child lock inversions.

### 5.3 4-Lane Effect Outbox (24 EffectKinds), `DelegateLaunchAdmission`, Causal FIFO & 4 Bypasses

Matching `T3/EffectWorker.ts:1159-1261` and `T3/EffectOutbox.ts:194-213`, each lane distinguishes **`soft_slots`** (nominal concurrency), **`hard_in_flight_cap`** (absolute upper bound on simultaneous in-flight executions), and **`soft_slot_release_after`** (how long a slow execution holds a soft slot before releasing it so other threads can proceed while the slow execution continues running under `hard_in_flight_cap`—this is **NOT** a retry-triggering step timeout!):

| Lane | `soft_slots` | `hard_in_flight_cap` | `soft_slot_release_after` | Effect Kinds (Exact 24 Known + `Unknown`) | SQL-Enforced Per-Class Admission Policy (B8, DEF-09) |
|---|---|---|---|---|---|
| `Control` | 8 | 16 | 30 s | `ProviderTurnInterrupt`, `DelegatedTasksStop`, `RuntimeRequestRespond` *(all `Interrupt` class)*; `ApplyModelSelection`, `ApplyThreadTitle`, `ProviderThreadDetach`, `ProviderThreadRollback`, `DelegatedTaskLaunch` *(all `Other` class)* | **Interrupt & Approval Reserve (`admission_class = 'interrupt'`):** claims `interrupt` (`ProviderTurnInterrupt`, `DelegatedTasksStop`, `RuntimeRequestRespond`) first up to all free slots; reserves `>= 2` soft slots (and `4` hard slots) exclusively for `interrupt` before claiming `other`. 100 `other` control rows can never starve a Stop or human Approval reply! |
| `Turns` | 20 | 64 | 10 s *(releases soft slot on slow cold start; execution continues under hard cap)* | `ProviderTurnStart`, `ProviderTurnRestart`, `ProviderTurnSteer`, `ProviderRuntimeContinue` | **Foreground Reserve & Keyset-Paged Quota Filter:** claims `admission_class = 'foreground'` (non-subagent threads) first; when `free_hard_slots <= 1`, claims `foreground` ONLY. When `free_hard_slots >= 2` and slots remain, claims `admission_class = 'delegate'`. Whenever `DelegateLaunchAdmission.quota_blocks()` is non-empty, `ClaimEffects` keyset-pages over `(available_at, priority DESC, seq_order)` (`MAX_QUOTA_SCAN_PAGES = 16`, page size `32`, max `512` heads/tick), skipping blocked `(provider_instance_id, model)` pairs so 100 rate-limited rows never hide a healthy provider. |
| `Titles` | 3 | 3 | 30 s | `ThreadTitleGenerate` | Equal soft/hard caps (`3/3`), `admission_class = 'other'`; guarantees at most 3 concurrent title generations even after soft-slot release. |
| `Housekeeping` | 4 | 8 | 30 s | `CheckpointCapture`, `IsolationPrepare`, `ObligationUndo`, `PendingSettleScript`, `HostCheckRun` *(sub-cap `<= 2` concurrent checks)*, `Ext { name }`, `WorktreeCleanup`, `CheckpointPrune`, `ThreadArtifactsCleanup`, `EventLogPrune`, `DeletedThreadPurge` (+ `EffectKind.Unknown`) | Claims `admission_class = 'other'` with `deleted_thread_cleanup = 0` (live `CheckpointCapture`, `IsolationPrepare`, `ObligationUndo`, `PendingSettleScript`, `HostCheckRun`, `Ext`, threadless ops) strictly before `deleted_thread_cleanup = 1` (bulk deleted-thread cleanup). `HostCheckRun` enforces an internal sub-cap of `<= 2` concurrent test/lint processes so checks never starve `CheckpointCapture` or `IsolationPrepare`. |

#### Per-Account `DelegateLaunchAdmission` (`T3/DelegateLaunches.ts:30-32`, B10)

To prevent 30 concurrent subagent cold starts against one provider account from hitting rate limits simultaneously and stampeding retries, `orch.runtime` runs a per-`(provider_instance_id, model)` launch admission controller:

```blood
namespace orch.runtime

@derive(Copy, Eq, Show)
pub enum LaunchAdmissionState {
    Healthy,
    Probing { next_probe_at_ms: i64, observation_until_ms: i64, probe_in_flight: bool },
    Recovering { successes_since_probe: u32, target_window: u32 },
}

@derive(Eq, Show)
pub struct LaunchBucket {
    pub state: LaunchAdmissionState,
    pub last_rate_limit_ms: Option<i64>,
}

/// Thread-safe per-(provider_instance_id, model) launch admission controller (B10).
/// Stored inside `std.sync.Shared<std.sync.Mutex<DelegateLaunchAdmission>>`.
pub struct DelegateLaunchAdmission {
    buckets: std.SecureMap<QuotaBlockKey, LaunchBucket>,
    probe_backoff_ms: i64,        // default 2_000
    observation_window_ms: i64,   // default 30_000
    recovery_window_launches: u32,// default 24
}

pub fn DelegateLaunchAdmission.new(sip_key: std.crypto.SipKey) -> DelegateLaunchAdmission { ... }
/// Returns `true` if a launch may proceed now; `false` if parked/blocked (caller releases `Turns` soft slot).
pub fn DelegateLaunchAdmission.try_admit(mut adm: DelegateLaunchAdmission, key: QuotaBlockKey, now_ms: i64) -> bool { ... }
pub fn DelegateLaunchAdmission.record_rate_limit(mut adm: DelegateLaunchAdmission, key: QuotaBlockKey, retry_after_ms: Option<i64>, now_ms: i64) { ... }
pub fn DelegateLaunchAdmission.record_success(mut adm: DelegateLaunchAdmission, key: QuotaBlockKey, now_ms: i64) { ... }
/// Active blocked keys passed to `WriteReq.ClaimEffects.quota_filter` on `Turns` (B8).
pub fn DelegateLaunchAdmission.quota_blocks(adm: DelegateLaunchAdmission, now_ms: i64) -> QuotaFilter { ... }
```

- **States:** `Healthy` (admits up to lane capacity) → `Probing` (entered on rate-limit/quota error; permits at most `1` probe launch at a time with `2_000 ms` backoff and a `30_000 ms` observation window) → `Recovering` (ramps linearly over a recovery window of `24` successful launches before returning to `Healthy`).
- **Non-blocking slot discipline:** A subagent launch waiting for admission releases its `Turns` soft slot while parked (preventing lane starvation of unrelated providers) and exposes active `quota_blocks(now_ms)` to the `Turns` lane keyset-paged claim filter.

#### Causal Per-Thread FIFO, Threadless Effects, Head-Recompute Bounds & the 4 Documented Bypasses

Whenever `StoreWriter` mutates `effect_outbox`:
- **Threadless effects (`thread_id IS NULL`, e.g. `EventLogPrune`, `Ext` timers, S6-9):** Have zero per-thread causal blockers; they insert directly into `effect_runnable_heads` (`admission_class = 'other'`, `thread_id = NULL`) on enqueue, delete directly by `effect_id` on claim/cancel/settle, and re-insert on retry.
- **Thread-scoped effects (`thread_id IS NOT NULL`):** `StoreWriter` loads **ALL** unsettled rows (`status IN ('pending', 'running')`) for `T` and recomputes `effect_runnable_heads` for `T`.
  - **Complexity bound (S6-8):** Recompute cost is O(U_thread) where `U_thread` is capped by `MAX_UNSETTLED_EFFECTS_PER_THREAD = 256` for normal threads; furthermore, enqueueing a non-bypassing effect onto a thread that already has a `running` or earlier `pending` non-title blocker skips full recompute in O(1). Thus even with 50,000 pending effects across 1,000 threads (`<= 50`/thread), every commit and claim stays O(1) amortized / O(log N) indexed.
- A `pending` candidate `E` (with `seq_order = S`) is runnable iff **every** blocker `B` in BOTH of the following sets satisfies `can_bypass(E, B) == true` (`T3/EffectOutbox.ts:537`):
1. **Every `status = 'running'` row for `T`** — *regardless of `seq_order`* (so a later `ProviderTurnInterrupt` that legally bypassed an earlier `ProviderTurnSteer` and is now `running` blocks that earlier steer from starting concurrently into a stopping turn; similarly, a `running` chat-only rollback blocks an earlier pending `CheckpointCapture`).
2. **Every `status = 'pending'` row for `T` with `seq_order < S`**.

```blood
namespace orch.core

/// Lightweight head descriptor used during `effect_runnable_heads` recomputation (P2-11).
/// Carries open `EffectKind` (including `EffectKind.Unknown(str)`) so downgraded binaries
/// recompute runnable heads cleanly without failing on unrecognized rows.
@derive(Eq, Show)
pub struct EffectHead {
    pub seq_order: i64,
    pub kind: EffectKind,
    pub status: EffectStatus,
    pub restore_files: bool,
}

/// Pure causal bypass predicate (`EffectOutbox.ts:194-213, 461-545`), applied to
/// BOTH all `running` rows (any seq_order) and all earlier `pending` rows (`seq_order < candidate`).
/// Conservative on `EffectKind.Unknown(_)` and `EffectKind.Ext { .. }`: never bypasses (returns `false`).
/// NOTE (DEF-03 / R23): ZERO `@budget(max_heap_allocs: 0)` on this production fn! Zero-alloc
/// enforcement lives strictly on a private test wrapper in `orch_core/outbox_tests.blood` (§10.4).
pub fn can_bypass(candidate: view EffectHead, blocker: view EffectHead) -> bool {
    if candidate.kind is EffectKind.Unknown(_)
        || blocker.kind is EffectKind.Unknown(_)
        || candidate.kind is EffectKind.Ext { .. }
        || blocker.kind is EffectKind.Ext { .. }
    {
        return false
    }

    // Bypass 1: `ThreadTitleGenerate` is isolated strictly to other `ThreadTitleGenerate`
    // effects on the same thread; it never blocks or is blocked by non-title effects.
    if candidate.kind is EffectKind.ThreadTitleGenerate
        || blocker.kind is EffectKind.ThreadTitleGenerate
    {
        return candidate.kind != blocker.kind
    }

    // Bypass 2: `ProviderThreadRollback` with `restore_files == false` (chat-only rollback)
    // bypasses an unsettled `CheckpointCapture` on the same thread.
    // Asymmetry: an earlier pending `CheckpointCapture` does NOT bypass a `running` Rollback.
    if candidate.kind is EffectKind.ProviderThreadRollback
        && !candidate.restore_files
        && blocker.kind is EffectKind.CheckpointCapture
    {
        return true
    }

    // Bypass 3: `ProviderTurnInterrupt` bypasses queued/running `ProviderTurnSteer`
    // so an urgent stop is never stuck behind a slow steer RPC.
    // Asymmetry: an earlier pending `ProviderTurnSteer` does NOT bypass a `running` Interrupt.
    if candidate.kind is EffectKind.ProviderTurnInterrupt
        && blocker.kind is EffectKind.ProviderTurnSteer
    {
        return true
    }

    // Bypass 4 (DEF-09 / R20 P2): `RuntimeRequestRespond` bypasses queued/running `ProviderTurnSteer`
    // so a human Approval / SecretRequest / UserQuestion reply is NEVER deadlocked behind a steer
    // waiting on the very same paused turn! (Provider adapter enforces capability gating if a
    // provider forbids concurrent steer + reply on the wire.)
    if candidate.kind is EffectKind.RuntimeRequestRespond
        && blocker.kind is EffectKind.ProviderTurnSteer
    {
        return true
    }

    false
}
```

### 5.4 No In-Process Lease Theft, Claim-Time `attempt_count`, Terminal Failure Settlement & `reconcileAfterProcessLoss`

1. **Zero in-process lease-expiry theft (`137_EffectClaimIndex.ts:7-11`):**
   There is no `lease_expires_at` column. Once a worker claims an effect (`status = 'running'`), no other in-process worker can steal it while the process is alive.
2. **Claim-Time `attempt_count` Increment & `crash_loop` Guard (DEF-16 / R16 P4):**
   `WriteReq.ClaimEffects` increments `effect_outbox.attempt_count = attempt_count + 1` **at claim time** (inside the claim TX, never deferred until error settlement).
   - **Clean Shutdown Refund:** `MaintenanceOp.RecordCleanShutdown` decrements `attempt_count = max(0, attempt_count - 1)` for `REPLAY_SAFE` rows cleanly aborted by graceful daemon shutdown so planned restarts do not consume retry attempts.
   - **Crash-Loop Guard:** During crash recovery (`reconcileAfterProcessLoss`), any `REPLAY_SAFE` row in `status = 'running'` whose `attempt_count >= max_attempts` is **NOT** requeued—it transitions directly to `status = 'failed', failure_class = 'crash_loop'` and runs its atomic domain settlement below so a poison-pill effect that crashes the daemon never causes an infinite boot loop!
3. **Compile-Time Linear Prompt-Dispatch Typestate (`ClaimedRun -> BarrierReceipt -> DispatchedRun | RefusedRun`, `F-01`, `N-05`, R23 P1):**
   `ProviderTurnStart` / `ProviderTurnRestart` / `ProviderRuntimeContinue` workers MUST pass through the sealed `orch.store` linear state machine defined in §4.4:
   - After `AllocateAttempt` commits, the worker constructs `ClaimedRun.for_attempt(entry, attempt_id)` (a flow token; pre-barrier aborts consume it via `ClaimedRun.abandon`),
   - Calling `StoreWriter.RecordPromptDispatched { claimed, now_ms, reply }` under `PRAGMA synchronous = FULL` consumes `ClaimedRun`, enforces Clause 1 (`Starting && !queue_held && active_attempt_id == attempt_id && prompt_dispatched_at IS NULL`), and mints at most one `BarrierReceipt` **post-COMMIT**,
   - `ProviderAdapter.start_turn(session, req, move barrier: BarrierReceipt, event_sink) -> StartTurnOutcome` is **infallible** (no `fails`) and consumes `BarrierReceipt` via `BarrierReceipt.into_dispatched` or `BarrierReceipt.into_refused`:
     - `StartTurnOutcome.Started { dispatched }` / `OutcomeUnknown { dispatched, .. }` carry linear `DispatchedRun`, whose **only** consuming exits are `DispatchedRun.finalize_run` or `DispatchedRun.hold_unknown_outcome` (compile-time guarantee that post-dispatch `TransportClosed` can NEVER loop back to retry!),
     - `StartTurnOutcome.NotSent { refused, retryable, code, message }` carries linear `RefusedRun`, consumed via `RefusedRun.settle_refused` and persisted via `ProviderBatchUnit.RecordPromptRefused` (Clause 3 / `N-05`).
4. **Cooperative In-Flight Cancellation & Linear `CancelSource` Registry (Compiler-Verified, B2):**
   `InFlightEffects` stores linear `CancelSource` handles in **`std.SlotMap<std.tasks.CancelSource>`** (`?Discard`) indexed by **`std.SecureMap<EffectId, std.SlotMap.Key<std.tasks.CancelSource>>`**, wrapped in `std.sync.Shared<std.sync.Mutex<InFlightEffects>>`:
   ```blood
   pub struct InFlightEffects {
       sources: std.SlotMap<std.tasks.CancelSource>,
       by_effect_id: std.SecureMap<EffectId, std.SlotMap.Key<std.tasks.CancelSource>>,
   }
   ```
   - `register(effect_id)`: replaces/cancels any prior entry, inserts fresh `CancelSource.new()`, returns `worker_src = CancelSource.share(src)`.
   - `cancel_effect(effect_id)` / `cancel_all()`: cancels via `SlotMap.get_view` without removing.
   - `unregister(effect_id)`: called in worker's `defer` (alongside `CancelSource.close(move worker_src)`), removes and closes stored source.
   - `close_all(move reg)`: invoked on teardown via `Shared.release_mutex_with`, draining and closing every remaining source.
   - Before settling completion or retry, `StoreWriter.SettleEffect` checks `status == 'running'` in SQLite: if already `cancelled`, returns `SettleEffectResult.AlreadyCancelled`.
   - **Stop-Exempt Effects (`ObligationUndo`, R16 P1):** Thread stop/cancellation (`cancelUnsettled`) **NEVER** cancels `EffectKind.ObligationUndo` rows! Cleanup sagas must run to `undone` or `stuck` even when a thread is cancelled or deleted.
5. **Stale Turn-Effect Execution Guard (B1):**
   Before dispatching `ProviderTurnStart`, `ProviderTurnRestart`, or `ProviderRuntimeContinue`, the `Turns` worker verifies inside its attempt-allocation / dispatch precondition that **`run.status == Starting && run.queue_held == 0 && (entry.attempt_id matches run.active_attempt_id)`**. If held, cancelled, finalized, or superseded, it settles as a stale no-op (`Completed`) without contacting the provider.
6. **Undecodable / Unknown Effect Row Handling (`T3/EffectOutbox.ts:932-940`, P2-11):**
   If a claimed row has `EffectKind.Unknown(_)` or unregistered `EffectKind.Ext { name }` or malformed `payload_json`, the worker immediately commits `SettleEffect(EffectSettlement.Failed { failure_class: "undecodable", code: "undecodable_effect_row", ... })` and runs the `run_id` failure settlement (if non-null) in the same TX.
7. **Atomic Terminal Failure Settlement (All 24 Known `EffectKind`s + `Unknown`) & Operator Dead-Letter Triage (DEF-16):**
   Whenever an effect exhausts `max_attempts`, hits `crash_loop`, or fails non-retryably, `StoreWriter.SettleEffect` executes the domain settlement in the **same `BEGIN IMMEDIATE` transaction** as `UPDATE effect_outbox SET status = 'failed', failure_class = ?` and opens an `attention_items` triage card where operator action is required:

   | `EffectKind` (24 Known) | Recovery Class | Atomic Domain Settlement Committed With `status = 'failed'` |
   |---|---|---|
   | `ProviderTurnStart`, `ProviderTurnRestart` | `PROCESS_BOUND` | Guarded by `owns_starting_run`: finalize run `Failed("turn_start_failed")`, release `ux_runs_active_per_thread`, emit `FailureNotice`, open attention item, recompute `work_state`, wake parent cohort if subagent, drain queue (`failStartingRun`). |
   | `ProviderRuntimeContinue` | `REPLAY_SAFE` | Same atomic `failStartingRun` settlement as `ProviderTurnStart` (`failure_code = "runtime_continue_failed"`). |
   | `ProviderTurnInterrupt` | `PROCESS_BOUND` | If run still `Starting \| Running` with `interrupt_requested == 1`: force-settle run `Interrupted("interrupt_timeout")`, cancel pending steers/requests, release active slot, wake parent cohort, drain queue. |
   | `ProviderTurnSteer` | `PROCESS_BOUND` | Mark `SteerRequest` turn item `SteerDeclined`, requeue steer message via `steer_queue_position` if run is still live or completed. |
   | `RuntimeRequestRespond` | `PROCESS_BOUND` | In one TX (`DEF-09`, `N-07`): keep `status = 'answered'` and `answer_json` intact and set `answer_delivery = 'undeliverable'`. For `UserQuestion`, enqueue the recorded answer as the thread's next queued `Message` (no Rank-1 card — nothing left for the human to do); for `Approval` / `Elicitation` / `SecretRequest`, open a Rank-1 `Attention` card (`BlockReason.AnswerUndelivered`). |
   | `ApplyModelSelection`, `ApplyThreadTitle` | `PROCESS_BOUND` | Record non-fatal warning event; thread stays runnable. |
   | `ThreadTitleGenerate` | `REPLAY_SAFE` | Record non-fatal warning event; thread stays runnable. |
   | `CheckpointCapture` | `REPLAY_SAFE` | Clear `runs.awaiting_checkpoint_capture = 0`, emit `CheckpointCaptureFailed`, trigger queue drain (`reactAfterFailedCapture`) so queued turns never wedge. |
   | `ProviderThreadDetach` | `REPLAY_SAFE` | Clear `is_active_owner = 0` on `provider_threads` so replacement session can attach. |
   | `ProviderThreadRollback` | `REPLAY_SAFE` | Emit `RollbackFailed` event; leave thread unlocked and runnable. |
   | `DelegatedTasksStop` | `REPLAY_SAFE` | Record durable `stop_cascade_incomplete` warning + open attention item; `threads.stop_requested = 1` continues blocking any child spawns; operator may `RedriveEffect`. |
   | `DelegatedTaskLaunch` | `REPLAY_SAFE` | Split by cause (`F-08`, I-13): on `'refused'` (or local `start_after_group_id` wave refusal), mark `remote_children.launch_state = 'refused'` (if remote), set `delegated_tasks.status = 'failed'`, and wake parent cohort. On `'outcome_unknown'` (bytes crossed wire before link failure), mark `remote_children.launch_state = 'outcome_unknown'` with `needs_work = 1`, **keep `delegated_tasks.status` non-terminal** (NEVER settle remote uncertainty), surface `WaitReason.RemoteUnreachable`, and open an operator attention item so `PeerSupervisor.lookup_launch` reconciles on reconnect. |
   | `IsolationPrepare` | `REPLAY_SAFE` | Mark `isolation_workspaces.status = 'failed'`, abort its `obligations` scope (`AbortObligationScope` -> enqueues `ObligationUndo` in reverse order), fail child run (`failure_code = "isolation_prepare_failed"`), wake parent cohort. |
   | `ObligationUndo` | `REPLAY_SAFE` *(stop-exempt)* | Mark `obligations.state = 'stuck'`, retain `failed` outbox row indefinitely, open high-priority operator attention item (`PurgeDeletedThread` refuses while any obligation is `stuck`); operator repairs and calls `RedriveEffect` or `DismissEffect`. |
   | `PendingSettleScript` | `REPLAY_SAFE` | Mark `pending_settle_scripts.status = 'failed'`, open attention item; worktree removal remains gated until operator redrives or dismisses with `skip_teardown`. |
   | `HostCheckRun` | `REPLAY_SAFE` | Insert `check_receipts (verdict = 'lost', provenance = 'observed_by_runtime')` (`CheckVerdict.Lost`; `F-06`), mark `review_gates.state = 'blocked'`, open attention item (never silently passes a gate!). |
   | `Ext { name }` | `REPLAY_SAFE` | Emit `effect.failed` with `effect_kind = name` on core event log for extension consumer, retain `failed` row until `RedriveEffect`/`DismissEffect`. |
   | `WorktreeCleanup`, `CheckpointPrune`, `ThreadArtifactsCleanup`, `EventLogPrune`, `DeletedThreadPurge` | `REPLAY_SAFE` | Retain `status = 'failed'` row **until operator-dismissed (`resolved_at IS NOT NULL`)** as cleanup guard; open operator attention item. |

   - **Operator Dead-Letter Triage Commands (`Principal.Human` + `HumanAuthority`, DEF-16 / R16 P4):**
     - `Command.RedriveEffect { effect_id }`: requires `status = 'failed'`, `resolved_at IS NULL`, and `effect_is_process_bound(kind) == false` (`REPLAY_SAFE` only); resets `status = 'pending', attempt_count = 0, available_at = now_ms`, rebuilds `effect_runnable_heads`, and wakes the target lane.
     - `Command.DismissEffect { effect_id, reason }`: sets `resolved_at = now_ms, resolution_note = reason`, resolves its attention item, and allows normal settled-outbox pruning after retention window.
8. **Startup `reconcileAfterProcessLoss(now_ms)` (`EffectOutbox.ts:826-866`):**
   Runs once at startup **inside a single `BEGIN IMMEDIATE` transaction**, strictly **before** recovery Step 2 evaluates runs:
   - All rows with **`status IN ('pending', 'running')`** and `effect_is_process_bound(kind) == true` (the **7** `PROCESS_BOUND` kinds) → `status = 'cancelled', completed_at = now_ms, last_error = 'process_loss'`.
   - All rows with `status = 'running'` and `effect_is_process_bound(kind) == false` (the **17** `REPLAY_SAFE` kinds, plus any `Unknown` rows):
     - If `attempt_count >= max_attempts` → `status = 'failed', failure_class = 'crash_loop', completed_at = now_ms`, executing the atomic failure settlement above (DEF-16).
     - Otherwise → `status = 'pending', claimed_at = NULL, claim_token = NULL, available_at = now_ms` (preserving `attempt_count`).
   - Rebuild `effect_runnable_heads` across all remaining `pending` rows (both thread-scoped and threadless).
   - All rows with `status = 'failed'` are left untouched until operator `RedriveEffect` / `DismissEffect`.

### 5.5 Retry/Backoff via `pkg/vendor/schedule`

Retries separate **monotonic backoff** (`u64` ns) from **wall-clock cron triggers** (`i64` ns), using verified `pkg/vendor/schedule` signatures (`schedule.blood:406-489`, `budget.blood:25-100`):
- **Effect & Provider Transient Retries (Combinator Ordering Rule, R19/R24):** Construct the zero-alloc `schedule.Schedule` AST with **`.capped(...)` strictly BEFORE `.jittered(...)`** (and optional `.min_delay(...)` when preserving provider `Retry-After` hints so jitter/cap never shrinks below a server-mandated retry floor):
  ```blood
  let retry_sched: schedule.Schedule = schedule.exponential(250_000_000u64)
      .capped(30_000_000_000u64)?      // MUST precede `.jittered(...)`
      .jittered(schedule.Jitter.Full)?
      .with_recurs(5u64)?
  ```
  Because `schedule.Driver` is opaque/non-serializable, durable retry persistence stores `(attempt_count, available_at)` in `effect_outbox` and computes each next delay deterministically via `next_backoff_ns(retry_sched, attempt_count, entropy_seed, retry_after_hint_ns)` by stepping a fresh `Driver` to `attempt_count` and applying `max(step_delay, retry_after_hint_ns)`. In-memory tight retry loops (e.g., transient `Error.Busy` settlement retry) drive `Driver.step(now_mono_ns, entropy, hint)` directly without calling `schedule`'s blocking `run.blood` runners.
- **Shared Retry Storm Protection (`schedule.RetryBudget`):** Wrap `schedule.RetryBudget.new(capacity, reward)` in `std.sync.Shared.new(budget)` per provider instance—for example `RetryBudget.new(capacity: 50u64, reward: 1u64)` spending `cost: 5u64` per retryable failure via `budget.try_spend(5u64)` and refilling via `budget.record_success()` on each successful provider call (giving an initial 10-retry burst and a 20% steady-state retry-to-success ratio without any heap allocations or FDs).
- **Wall-Clock Schedules (`orch.schedule` extension, §8.6):** Recurring jobs use `schedule.CronSchedule` (24-byte `Copy`, wall-clock `i64` ns) with a `ZoneOffsets` port (`next_after_with_offset`), never mixing wall-clock instants into monotonic `Driver` clocks.

### 5.6 Streaming Pipeline: Coalescing, `ProviderCommitBatch`, `CommandOutputHub`, `StreamCursor`, and `FleetAttention`

1. **`ProviderTextDeltaCoalescer` & Idle Flush Merge:**
   - Each live attempt's consumer task merges the provider event channel with an idle-flush ticker using **halt-on-left** semantics (`RunExecutionService.ts:2546-2553`): when the provider stream closes, the idle-flush task is cancelled immediately and never keeps the stream alive.
   - Adjacent `AssistantMessage` / `Reasoning` text deltas for the same `(attempt_id, item_id)` pass through the stream's stateful `StreamRedactor` (§9.3, writing into a reusable `std.bytes.Bytes` buffer), append into an in-memory buffer, and flush on: (a) non-delta event boundary, (b) `>= 16 KiB` buffered text, or (c) `50 ms` idle clamp (`now = max(wall_now, woke_at)` guarded by monotonic clock so early timer wakeups never spin). Non-streaming provider metadata (`ToolCallStarted.args_json`, `ToolCallFinished.summary_json`, `RuntimeRequestOpened.payload_json`, `last_error`, `failure_message`) also passes through `StreamRedactor.redact_complete_str` before entering `ProviderCommitBatch` (S6-6).
2. **`ProviderCommitBatch` (`ProviderCommitBatch.ts:117-143`, S6-11):**
   - Aggregates streaming snapshot commits across concurrent runs into one `WriteReq.CommitProviderBatch` transaction:
     - **Batch limits:** up to `64` raw incoming units OR `1 MiB` serialized payload, whichever hits first.
     - **Order-preserving coalescing (BEFORE SQL):** Adjacent streaming deltas for the same `(thread_id, run_id, item_id)` concatenate in memory into one `ProviderBatchUnit.AppendTextDelta` unit while preserving strict causal order relative to non-coalescable control/tool events.
     - **Selective `synchronous = NORMAL` strictly for pure text-delta batches (DEF-05 / R24 P3):** If a batch contains **only** `ProviderBatchUnit.AppendTextDelta` units (and `!cfg.strict_durability`), `StoreWriter` executes it under `PRAGMA synchronous = NORMAL`; any batch containing control/tool/request/usage/native-child/finalization units runs under **`PRAGMA synchronous = FULL`**.
     - **Append-only chunked writes & rolling savepoint:** Each post-coalescing unit executes inside `SAVEPOINT batch_unit` → `INSERT INTO turn_item_chunks ...` (or targeted DML) → `RELEASE batch_unit` (on error: `ROLLBACK TO batch_unit; RELEASE batch_unit`), staying well under `bsqlite`'s 64-savepoint cap.
     - **Backpressure & fairness:** max `256` queued batch units; `30 s` anti-starvation flush ceiling; `100 ms` background barrier before low-priority streaming flushes contend with foreground control commits.
3. **`CommandOutputHub` (64 KiB ANSI-Folding Ephemeral Ring):**
   - Tool shell stdout/stderr chunks pass through `StreamRedactor` (§9.3), bypass SQLite entirely, and stream into a per-`(thread_id, call_id)` fixed `64 KiB` ring buffer (`CommandOutputHub`) that folds carriage-return (`\r`) progress bars and trims partial UTF-8/ANSI CSI sequences on ring wrap (`floor_char_boundary`).
   - Only a bounded summary tail (`<= 8 KiB`) is persisted into `turn_items.payload_json` when the tool finishes (with larger outputs spilled to `artifacts`, I-15).
4. **Subscribe-Before-Highwater, `(log_run_id, sequence)` `StreamCursor`, Heartbeats & Separate `FleetAttention` Stream (DEF-10, R20 §3.8, R21 §2.2):**

```blood
namespace orch.runtime

@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum OffsetEncoding {
    Utf8Bytes,
}

@derive(Eq, Show, std.Json)
@std.Json(tag: "frame", rename_all: "snake_case")
pub enum StreamFrame {
    /// Emitted first on every stream open; uses per-process `log_run_id` (DEF-10 / R21)
    /// so DB backup-restore or re-init ALWAYS invalidates stale cursors.
    Handshake {
        protocol_version: u32,
        offset_encoding: OffsetEncoding,
        cursor: StreamCursor,
        resumed: bool,
    },
    Snapshot {
        cursor: StreamCursor,
        thread_json: str,
    },
    Event {
        cursor: StreamCursor,
        event: DomainEvent,
    },
    TextDelta {
        thread_id: ThreadId,
        run_id: RunId,
        item_id: TurnItemId,
        /// UTF-8 byte offset on a guaranteed scalar boundary (`str.floor_char_boundary`).
        utf8_offset: u64,
        utf8_chunk: str,
    },
    CommandOutput {
        thread_id: ThreadId,
        call_id: str,
        stream: str,
        utf8_chunk: str,
    },
    /// Separate conflating fleet attention stream frames (R20 §3.8; never starved by text deltas).
    AttentionSnapshot {
        cursor: StreamCursor,
        items_json: str,
    },
    AttentionUpsert {
        cursor: StreamCursor,
        item_json: str,
    },
    AttentionRemove {
        cursor: StreamCursor,
        attention_id: AttentionId,
    },
    Heartbeat {
        server_time_ms: EpochMs,
        head_cursor: StreamCursor,
    },
    NeedsResync {
        reason: str, // pruned | log_run_diverged | budget_overflow
        head_cursor: StreamCursor,
        pruned_through: Sequence,
    },
}
```

   - **Backup-Safe Resume (`decide_resume`, DEF-10 / R21 §2.2):** On reconnect with `after: Option<StreamCursor>`, `StoreReaderPool.GetLogRuns` returns the append-only `event_log_runs (ordinal, log_run_id, started_after)` chain plus `head` and `pruned_through`. Resume succeeds iff `after.log_run_id` appears at index `i` in `event_log_runs`, `after.sequence` falls within that run's valid range (`>= runs[i].started_after`, `<= runs[i+1].started_after` if not latest, else `<= head`), AND `after.sequence >= event_log_pruned_through`. If the DB was restored from backup (new `log_run_id` or shortened range on the restored run), `decide_resume` returns `NeedsResync { reason: "log_run_diverged" }` immediately!
   - **Subscribe-Before-Highwater Protocol:**
     1. Register the subscriber's bounded `std.sync.Channel<StreamFrame>` in `LiveStreamHub` **first**.
     2. Read the bounded snapshot from `StoreReaderPool` and record `snapshot_cursor`.
     3. Emit `Handshake`, then `Snapshot`, then drain buffered live events dropping `sequence <= snapshot_cursor.sequence`.
   - **Dual Independent Stream Budgets (R20 §3.8):**
     - **Thread Detail Stream:** `LiveStreamBudget { max_items: 1_000, max_bytes: 8_388_608 }` with ACK-credited debits (explicit client `Ack { cursor }` on network transports; transport pull on local IPC).
     - **`FleetAttention` Stream:** Separate channel with its **own** `LiveStreamBudget { max_items: 512, max_bytes: 2_097_152 }` carrying **only** `AttentionSnapshot` / `AttentionUpsert` / `AttentionRemove` / `Heartbeat` frames, conflated by `attention_id`. A noisy tool streaming 10 MB/s of logs can NEVER starve or evict an urgent human approval card!
   - **Heartbeats & Liveness (R21):** Server emits `StreamFrame.Heartbeat` every **`20 s`**; clients treat `75 s` without frames as transport loss and reconnect with their last `StreamCursor`.
   - **UTF-8 Delta Offset Contract (Appendix A #2):** Native Blood streaming defines `utf8_offset` strictly in **UTF-8 byte offsets** on scalar boundaries (`str.floor_char_boundary`).

### 5.7 Version-Fenced `DueHint` Single-Timer Scheduler (30 s Suspend Cap & Scoped Clock-Setback Clamp, DEF-15)

Instead of spawning one sleeping task per delayed effect, timer, wait, snooze, or usage-limit resume, a single `DueHintScheduler` task (in Scope 3) sleeps on a repeatable cap-1 wake channel `wake_ch: std.sync.Channel<()>` using `wake_ch.recv_timeout(min(sleep_ns, MAX_SLEEP_NS))`:

```blood
namespace orch.runtime

/// Mandatory 30 s maximum sleep ceiling (DEF-15 / R03, R16, R19):
/// - Laptop suspend/resume advances wall clock while CLOCK_MONOTONIC freezes -> capped sleep
///   guarantees missed timers/waits fire within <= 30 s of resume.
/// - Bidirectional wall-vs-monotonic drift detection catches both forward AND backward NTP jumps.
pub const DUE_HINT_MAX_SLEEP_NS: u64 = 30_000_000_000u64

pub struct DueHintState {
    pub version: u64,
    pub next_due_at_ms: Option<i64>,
    pub last_wall_ms: i64,
    pub last_mono_ns: u64,
}
```

- **Unified Due Sources:** `StoreReadReq.NextDueTimestamp` computes `MIN(...)` across ALL 8 durable time sources:
  1. `effect_runnable_heads.available_at` (retry backoffs),
  2. `threads.usage_limit_resume_at` (usage-limit parks),
  3. `pending_settle_scripts.available_at` (deferred teardown retries),
  4. `durable_waits.due_at` (`state = 'armed'`),
  5. `spawn_groups.deadline_at` (`status = 'open'`),
  6. `decision_gates.expires_at` (`status = 'pending'`),
  7. `attention_items.snoozed_until` / `notify_after` (`state IN ('open', 'snoozed')`) and `budget_scopes.deadline_at` (`state IN ('open', 'wrap_up')`),
  8. `due_timers.due_at` (all live rows — fired/cancelled timers are deleted on settle; `F-12`, serving `orch.schedule` and I-16 extensions) and `thread_context_state.cache_expires_at` (Tier 2 idle compaction).
- **Scoped Clock-Setback Clamping (DEF-15 / R19 P1):** On every wake (at least every 30 s), `DueHintScheduler` compares wall-clock delta (`now_wall_ms - last_wall_ms`) against monotonic elapsed time (`(now_mono_ns - last_mono_ns) / 1_000_000`):
  - **Backward wall jump (`wall_delta < mono_delta - 5_000 ms`):** Dispatches `MaintenanceOp.RescheduleAfterClockSetback { max_backoff_ms: 30_000i64 }` which clamps **STRICTLY retry-backoff timestamps** (`effect_outbox.available_at`, `effect_runnable_heads.available_at`, `pending_settle_scripts.available_at`) exceeding `now_ms + 30_000 ms`. It **NEVER** clamps `due_timers`, `durable_waits`, `threads.usage_limit_resume_at`, `spawn_groups.deadline_at`, `decision_gates.expires_at`, `attention_items.snoozed_until`, or `orch.schedule` wall schedules (fixing DEF-15 where a 6 s NTP step previously collapsed a 12-hour schedule into 30 s!).
  - **Forward wall jump (e.g. laptop wake after suspend, `wall_delta > mono_delta + 5_000 ms`):** Immediately triggers `FireDueTimersAndWaits` + `DispatchDueUsageLimit` + outbox lane wakes so due waits/schedules fire cleanly without waiting for stale sleep timers.
- **Version Fence:** After dispatching due work and querying the next `db_next_due`, `DueHintScheduler` writes `next_due_at_ms` **only if `state.version == v`**.

### 5.8 Clean Inside-Out Shutdown & Drain Protocol (Compiler-Verified in `b2-proto/`)

Shutdown is strictly two-part so callers can signal shutdown from anywhere inside `OrchestratorRuntime.run(cfg) { rt => ... }` while the enclosing lexical scopes execute the deterministic drain inside `defer` blocks (guaranteeing identical drain on both normal return and `?` failure exit):

- **Signal (`rt.shutdown(grace_ms)`):** Transitions the intake gate to `Draining` (rejecting new external commands without dropping in-flight finalization writes), records `grace_ms`, and calls `std.tasks.CancelSource.cancel(rt.scope3_cancel)`. Returns immediately—never joins inline.
- **Inside-Out Scope Drain (Executed Automatically in `OrchestratorRuntime.run` `defer` Blocks):**
  1. **Release `RuntimeHandle` sinks & Drain Scope 3 (innermost pollers only):** Release caller's `RuntimeHandle` sinks/handles, ensure `CancelSource.cancel(scope3_cancel)` has fired, close `due_wake_ch`, and `scope3_task.join_ok()`. Scopes 0–2 remain **uncancelled** so channels stay open for final commits.
  2. **Drain Scope 2 (`SessionSupervisor` + 4 Lane Workers + RunExecution):** Close `sup_ch` (waking `SessionSupervisor`'s `defer` which sets `slot.request_close()` + `Sink.close(cmd_sink)` on every live idle or active actor, closes `start_ch`, and joins every actor task within `grace_ms`), close all 4 lane repeatable wake `Channel<()>`s, cancel straggling in-flight effects after `grace_ms` via `in_flight.cancel_all()`, and join `sup_task` and all lane tasks.
  3. **Drain Scope 1 (`ProviderCommitBatch`):** Close `batch_ch` so remaining coalesced streaming chunks flush to `StoreWriter`, and `batch_task.join_ok()`.
  4. **Finalize & Drain Scope 0 (`StoreWriter`):** If all provider turns settled/detached cleanly within `grace_ms`, send `WriteReq.RunMaintenance(MaintenanceOp.RecordCleanShutdown)` (setting `orch_meta.last_clean_shutdown_at`, refunding `attempt_count` on cleanly interrupted `REPLAY_SAFE` rows so planned restarts never trigger `crash_loop`, and marking never-dispatched user runs `has_unclaimed_shutdown_resend = 1`), run `PRAGMA wal_checkpoint(TRUNCATE)`, close `write_ch`, and `writer_task.join_ok()`.
  5. **Consume linear handles in LIFO order:** Drain/close `write_ch`, `batch_ch`, `sup_ch`, `lane_wake_ch`, `due_wake_ch`; close `StoreReaderPool` and `StoreWriter` `bsqlite.Database` handles; release `scope3_cancel` (`CancelSource.close`) and `in_flight` (`Shared.release_mutex_with` calling `InFlightEffects.close_all`).

### 5.9 Deterministic `ProgressGuard` Loop Detector & Provider-Silence Liveness Ladder (I-14, R14/R19)

To prevent autonomous agents from burning budgets in infinite tool-call loops, compaction loops, or silent zombie turns without ever resorting to LLM watchdog loops (anti-pattern `R-01`), `orch.core` runs a **pure, O(1), zero-LLM `ProgressGuard`** per active run plus a capability-gated **`ActivityProbe`** silence ladder:

```blood
namespace orch.core

/// Fixed-size O(1) deterministic loop detector attached per active run (`r14` P3, `r19` P2).
@derive(Eq, Show)
pub struct ProgressGuard {
    /// Fixed 32-entry ring of `siphash(tool_name, canonical_args_hash, error_code_hash)`.
    pub sig_ring: [u64; 32],
    pub ring_len: u32,
    pub consecutive_empty_turns: u32,
    pub consecutive_compactions_without_progress: u32,
    pub nudge_sent: bool,
}

@derive(Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum ProgressVerdict {
    Ok,
    /// First trip: inject ONE structured `Principal.System` recovery steer ("change strategy or report_outcome(blocked)").
    NudgeOnce { reason_code: str },
    /// Second trip (or after nudge fails to break cycle): stop run as `Failed("stuck")` + open attention card.
    StopStuck { reason_code: str },
}
```

- **Four Deterministic Stuck Rules:**
  1. **Periods 1–4 Tool-Call Cycles:** Detects identical repeating tool-call/error signature patterns of period `k ∈ {1, 2, 3, 4}` repeating `>= 3` consecutive cycles (e.g. `A,A,A`, `A,B,A,B,A,B`, `A,B,C,A,B,C,A,B,C`) with zero intervening new artifact/file progress.
  2. **Empty-Turn Spin:** `>= 3` consecutive turns with 0 tool calls and `< 16` non-whitespace chars.
  3. **Compaction Loop:** `>= 2` consecutive compactions without a single net forward progress event (tool call success, file edit, or artifact publish).
  4. **In-Progress Neutrality:** `ProviderEvent` showing a legitimately long-running tool (`ToolCallStarted` still executing with `ActivityProbe.Active`) is **neutral**—it neither advances nor trips `ProgressGuard`.
- **Action Policy (Nudge-Once-Then-Fail):** First detection injects **one** `Principal.System` steer advising the agent to change strategy or call `report_outcome(status = blocked)`. If the cycle persists after the nudge, `ProgressGuard` returns `StopStuck`, interrupting the run (`status = 'failed', failure_code = 'stuck'`), recording `OutcomeKind.Stuck`, and opening a `Blocked` attention card.
- **Provider-Silence Liveness Ladder (`ActivityProbe`, R19 P3):** When a live turn produces zero streaming events past `silence_warn_ms` (default `120 s`), the runtime calls `ProviderAdapter.probe_activity(session)` returning **`Active | Idle | Unknown`**.
  - `Active` (e.g. child subprocess alive and burning CPU/waiting on network) → reset silence timer.
  - `Idle` (provider reports turn no longer executing without terminal event) → reconcile/interrupt cleanly.
  - **`Unknown` NEVER auto-kills the turn!** Instead it opens a `StuckSuspected` attention card so the human can inspect or interrupt—preventing false kills of slow test suites or reasoning models.

---

## 6. Subagent Orchestration Protocol

### 6.1 Core Subagent Tools & Contracts (9 Core + Deferred Discovery)

The orchestration control plane exposes **9 canonical core orchestration tools** (plus deferred `report_progress`, `message_task`, and `tool_search` / `tool_call` for deferred discovery, §6.9) to any provider adapter via `orch.mcp` (layered atop vendored Blood `0.0.25` `pkg/mcp` + `pkg/jsonrpc`):

| Tool Name | Mode / Behavior | Blocking? | Idempotency Key |
|---|---|---|---|
| `delegate_task` | Spawns a child thread (or tracked follow-up via `reuse_child_thread_id`) + child run under authenticated `caller` `parent_run_id` in `async` or `wait` mode; supports `profile_name`, `role_id`, `spawn_group_id` + `join_spec` + `start_after_group_id`, `input_artifacts`, `checks`, `completion_wake`, and `target_environment`. | `async`: no; `wait`: blocks off-lock up to `timeout_ms` (max `45_000 ms`) | `stable_command_id("delegate_task", parent_run_id, client_request_id)` |
| `task_status` | Reads durable projection + live `workState` + read-only native child work + typed `explain` (`Vec<WaitReason>`) + `NextAction` + `outcome` (`OutcomeReport` + runtime-verified `check_receipts`) for one `task_id` owned by caller's thread tree; reading a terminal `ResultAvailable` calls `AcknowledgeTask` (`Pending \| Claimed \| Delivered → Acknowledged`). | No | Read-only (ack write keyed by `(task_id, delivery_generation)`) |
| `task_cancel` | Idempotently cancels a live delegated task (or `spawn_group_id`), sets durable `stop_requested = 1` + global `stop_seq` on its entire descendant subtree, and cascades cancellation. | No | `stable_command_id("task_cancel", parent_run_id, task_id)` |
| `pending_request` | `action: list \| read \| respond` for pending **`UserQuestion`** requests on caller's own thread or descendant child threads (`toolkits/thread/tools.ts:166`). **Cannot list, read, or approve `Approval` or `SecretRequest` items** (split command handler; human-only via `HumanAuthority`). | No | `stable_command_id("pending_request", caller_run_id, request_id)` |
| `orchestrator_capabilities` | Returns available `ProviderInstanceId`s, models, named `DelegateProfile`s, valid `options` schemas, effective `RuntimeMode` / `InteractionMode` / `CapabilityProfile` ceilings from `AuthContext`, registered `IsolationKind`s, and active remote `EnvironmentId`s. | No | Read-only |
| `submit_output` | Validates and records structured JSON output against the current run's `output_schema_json` (runtime Draft 2020-12 JSON Schema subset). | No | `(run_id, sha256(output_json))` |
| `report_outcome` | Explicit completion protocol (`r01`, `r14`, `r17` P3, `F-11`, `N-06`): accepts wire `AgentOutcomeReport { kind: Done \| Partial \| Blocked \| Failed \| Cancelled \| NeedsDecision, summary, remaining, evidence: Vec<AgentEvidence>, follow_ups }`; lowering unconditionally stamps `Provenance.ClaimedByAgent` and `StoreWriter` binds `attempt_id` from the run's active attempt (runtime attaches `ObservedByRuntime` check receipts separately). Runs ending without calling it record `OutcomeKind.EndedWithoutReport`. | No | `stable_command_id("report_outcome", caller_run_id, sha256(report))` |
| `wait_for` | Arms a **durable, zero-LLM model-free wait** (`durable_waits` + `thread_holds`, `r16` P3): `timer`, `signal` (also carries host events via `DeliverSignal`), or `join` (`spawn_group_id`) with mandatory `due_at` deadline; releases the model turn and wakes the thread automatically when the predicate fires. | No *(ends turn cleanly)* | `stable_command_id("wait_for", caller_run_id, client_request_id)` |
| `artifact` | `action: publish \| list \| read \| retire` on the Scoped Artifact Blackboard (`thread` or `root` scope for agents; `project` promotion is human-only, §6.10) with CAS `expected_version` and `board_cursors` delta reads. | No | `stable_command_id("artifact", caller_run_id, name + ":" + expected_version)` |

*Deferred core tools (`VIS_DEFERRED`, discoverable via `tool_search` and callable via `tool_call`):* `report_progress` (structured progress phase + CAS revision for UI/coordinator), `message_task` (follow-up guidance to a live descendant task: steers if supported, else queues).

### 6.2 `stableCommandId` Atomic Idempotency & Payload-Hash Conflict Guard

```blood
namespace orch.core

/// Deterministic idempotency key for tool retries and crash replay.
/// Uses SHA-256 over length-prefixed UTF-8 segments so delimiters can never collide.
pub fn stable_command_id(scope: str, parent_id: str, client_request_id: str) -> CommandId {
    // sha256("v2|" + len(scope) + ":" + scope + "|" + len(parent_id) + ":" + parent_id
    //        + "|" + len(client_request_id) + ":" + client_request_id)
    // formatted as "cmd_" + lower_hex(digest[0..16]), parsed via CommandId.parse
    ...
}
```

- When `delegate_task` arrives with `client_request_id`, `StoreWriter.CommitCommand` checks `command_receipts(command_id)` **first under the thread lock (before any mode/fan-out/question gates)** (`T3/Orchestrator.ts:20610-20625`). Per §4.4 (P2-15), `payload_hash` hashes **only caller-supplied semantic fields** and excludes freshly generated `task_id`, `child_thread_id`, and `child_run_id` values:
  - Matching `command_id` + matching `payload_hash` → replays the exact original `TaskId` and `child_thread_id` (`CommitOutcome.Duplicate`) without spawning duplicates even if the retry generated fresh candidate IDs or fan-out caps/modes changed since the original call.
  - Matching `command_id` + **different** `payload_hash` → refuses with `CommitOutcome.Conflict` (`ToolFailureCode.Conflict`, matching `MCP.ts:4702`).
- **Retention & Omission Policy:** Receipts are retained for the **entire lifetime of their thread** (purged only by `DeletedThreadPurge`, never by age; `T3/ProjectionMaintenance.ts:840`). Omitting `client_request_id` generates a fresh random `CommandId` and explicitly provides **zero retry-deduplication safety**.

### 6.3 Durable Parent-Run Generation/Cohort Delivery, Wake Policies & Wake Budgets

To prevent 30 concurrent child completions from firing 30 separate wake turns—or losing a child result when a wake run fails—every parent run owns a `DelegatedCompletionCohort` (`orchestrationV2.ts:887-922`, `Orchestrator.ts:18561-18740, 19634`):

1. **Wake Policies (`CompletionWake`, R01/R17/R22):**
   - `Always`: Always wake parent via cohort batching when child reaches `ResultAvailable`.
   - `SettledOnly`: Initial mode for `delegate_task(mode: "wait")` (returns inline if parent stays blocked; upgraded to `Always` on timeout/cancel/crash).
   - `OnJoin`: Suppresses individual child wakes until the child's `spawn_groups` join predicate becomes `satisfied`, `unsatisfiable`, or `expired` (§6.7)—then claims the entire group in **one** wake turn.
   - `AttentionOnly`: Never auto-wakes the parent LLM; records result + opens an `attention_items` card only if child failed, stalled, or requested input (saves tokens on background/routine work).
   - `BoardOnly`: Publishes child output artifact onto the root blackboard and marks `completion_delivery = Acknowledged` without waking the parent LLM at all.
2. **Cohort Lifecycle (`CohortDisposition`, B5):**
   - `Open`: Parent run is active or waiting on children; terminal children accumulate with `completion_delivery = Pending`.
   - `Stopped`: Parent was explicitly interrupted/stopped (`T3/Orchestrator.ts:5228-5246`). **In the stop transaction itself**, every `Pending` and `Claimed` delegated task belonging to the stopped cohort transitions atomically to `completion_delivery = Disposed` (except tasks explicitly flagged `keep_open_on_stop = 1`, e.g., background audit/teardown monitors). Any child task that reaches terminal status *later* while its parent cohort remains `Stopped` (and `!reopened_after_stop`) transitions **directly to `Disposed`** instead of accumulating in `Pending`. Thus a stopped parent (including a cancelled middle thread in a depth-3 chain) never stays stuck in `WaitingForChildren` forever and cleanly reaches `ResultAvailable` to report back to its own parent. If a subsequent accepted human/parent follow-up turn reopens delivery, `reopened_after_stop = true` is set for newly spawned tasks.
   - `Disposed`: Parent thread deleted or cohort permanently abandoned; all remaining undelivered tasks transition to `Disposed`.
3. **Exact 3 Cohort Claim Rules (Batching Without Overwriting + 4,000-Token Wake Budget, I-15):**
   When a delegated child reaches `WorkState.ResultAvailable` (terminal task status), its parent cohort is `Open`, its `CompletionWake` permits waking (and any `spawn_groups` join precondition is satisfied):
   - **Rule 1 — No active delivery (`cohort.delivery == None`):** Allocate `gen = cohort.next_generation`, increment `cohort.next_generation += 1`, set `cohort.delivery = Some { generation: gen, message_id, task_ids: [task_id] }`, mark task `Claimed (delivery_generation = gen)`, and atomically enqueue one `QueueLane.Completion` wake run on the parent thread.
   - **Rule 2 — Active delivery run exists and is still `Queued` (`Orchestrator.ts:18622`):** **Append** `task_id` to `cohort.delivery.task_ids` under the **same `generation`**, update the queued wake message payload with the combined results, and mark the newly completed task `Claimed (delivery_generation = delivery.generation)`—creating **zero** extra wake turns!
   - **Rule 3 — Active delivery run is already in flight (`Starting | Running`, `Orchestrator.ts:18666`):** Leave the newly completed sibling task `Pending` (do **not** overwrite `cohort.delivery`). When the in-flight delivery run terminates, the run-end listener claims all remaining `Pending` tasks into a single successor generation wake.
   - **4,000-Token Wake Cap & Automatic `> 8 KiB` Spill (I-15 / R22 P3):** Any child result exceeding `8 KiB` is automatically persisted as a pinned `root`-scope artifact (`artifact_pins(holder_kind = 'task_result')`) and replaced in the wake message by its `ArtifactRef` + `<= 1,200`-char summary. Furthermore, a single cohort wake message is capped at **`4,000` estimated tokens** across all batched children; excess child payloads degrade to compact `(task_id, outcome_kind, artifact_ref, summary)` pointers so a 30-child fan-out wake never blows the parent's context window!
4. **Delivery Completion & Failure Recovery (`Claimed → Pending`):**
   - `Claimed → Delivered` when the parent's `Completion` wake run is accepted by the provider (`prompt_accepted = true`).
   - `Delivered → Acknowledged` when the parent wake run completes OR caller reads the completed task via `task_status` (`WriteReq.AcknowledgeTask`).
   - **Wake Failure / Unread Steer Recovery (`Orchestrator.ts:19634`):** If the wake run transitions to `Failed` or `Interrupted`, or was injected as a steer that went unread, atomically revert every `Claimed` task matching that `delivery_generation` back to `Pending` and increment `delivery_retry_count` (up to `MAX_COHORT_WAKE_RETRIES = 3`; after 3 failed wake attempts, transition to `Disposed`, emit `CohortWakeExhausted`, and open an `attention_items` card).
   - **CAS Guard (`updateDelegatedCompletionOnly`):** Every delivery transition verifies `(task_id, expected_delivery_state, expected_generation)` inside `StoreWriter`.

### 6.4 `workState` Derivation (Fixing DEF-01 & DEF-04 via `thread_holds`) & `mode: "wait"`

1. **`workState` Derivation (`subagentProjection.ts:423-497`, DEF-01 / DEF-04):**
   Pure projection function evaluated inside `orch.store.projections` on every thread/run/child/hold commit (consistent 4-state `WorkState = Idle | Working | WaitingForChildren | ResultAvailable` everywhere, paired with typed `explain: Vec<WaitReason>`):
   - **`Working`:** Thread has ANY of:
     1. Active (`Starting | Running`) run,
     2. Non-held `Queued` run (`status == Queued && !queue_held`),
     3. **ANY held `Queued` run (`status == Queued && queue_held`)** — regardless of `user_authored`! *(Fixes P0 DEF-01: a delegated child run held on `OutcomeUnknown` or crash holds a durable `thread_holds ('held_run:<run_id>')` row and keeps `work_state = Working` with `WaitReason.HeldRunReview` so it is NEVER prematurely reported `ResultAvailable` to its parent while paused for human review!)*,
     4. `threads.usage_limit_resume_at IS NOT NULL` (`WaitReason.UsageLimitParked`, B6),
     5. Any armed `durable_waits` row (`state = 'armed'`, `WaitReason.ArmedWaitTimerOrSignal`) or pending `decision_gates` row (`status = 'pending'`, `WaitReason.DecisionGateOpen`), OR
     6. Any durable or live `process_bound` row in `thread_holds` (`WaitReason.ExtensionHold` / `HeldRunReview`).
   - **`WaitingForChildren`:** Not `Working`, and thread has ANY of:
     1. Delegated child whose `status IN (Pending, Running, WaitingForInput)` OR whose `completion_delivery IN (Pending, Claimed)` (excluding `AttentionOnly`/`BoardOnly` tasks already settled),
     2. Open `spawn_groups` row (`status = 'open'`), OR
     3. Any live row in `native_child_runs` (`state IN ('running', 'requires_action') AND holds_completion = 1`, backed by `process_bound` `thread_holds('native:<attempt_id>')`, fixing DEF-04 & `F-07`). *(Cleared on startup crash recovery because native subagents die with the provider subprocess.)*
   - **`ResultAvailable`:** Not `Working` and not `WaitingForChildren`, and thread has at least one terminal work run (`Completed | Failed | Interrupted | Cancelled`). **`ResultAvailable` means this thread's own work, holds, waits, and all its descendants' work are finished.**
   - **`Idle`:** Otherwise (no work runs, no active holds, and no live/undelivered children).
   - **Nested Completion Gate:** A delegated task transitions to terminal (`Completed | Failed | Cancelled`) and triggers parent cohort delivery **only when its child thread's `work_state` reaches `WorkState.ResultAvailable`**.
2. **`mode: "wait"` Inline Acknowledgement (`AcknowledgeTask`), Uninterruptible Finalizer & Startup Crash Upgrade (B4, DEF-18 / D13):**
   - A `delegate_task(..., mode: Wait, timeout_ms <= 45_000)` starts with `completion_wake = CompletionWake.SettledOnly`.
   - The MCP handler allocates a fresh one-shot `std.sync.WaitFlag` and waits for the child thread to reach `WorkState.ResultAvailable` OR an escalated `UserQuestion` OR `timeout_ms` OR caller cancellation.
   - **Inline Success Acknowledgement (`WriteReq.AcknowledgeTask`, B4, D13):** When the child reaches `WorkState.ResultAvailable` within `timeout_ms`, **before** returning the terminal result inline, the handler commits `WriteReq.AcknowledgeTask { task_id, expected_generation, allow_claimed_or_delivered: false }` transitioning `completion_delivery: Pending → Acknowledged` with a generation CAS check (and recomputing `work_state`). Likewise, calling `task_status` on a terminal task calls `AcknowledgeTask { allow_claimed_or_delivered: true }` accepting `Pending | Claimed | Delivered → Acknowledged` (fixing D13!).
   - **In-Process Uninterruptible Finalizer (`defer`):** On timeout, escalated question, or cancellation before inline terminal return, `defer` sends `WriteReq.UpgradeCompletionWake { task_id }` upgrading `completion_wake = Always`.
   - **Crash-During-Wait Startup Upgrade (§8.1 Step 1b):** Startup recovery upgrades every undelivered `delegated_tasks` row with `completion_wake = 'settled_only' AND completion_delivery = 'pending'` to `completion_wake = 'always'` before lanes open.

### 6.5 Structured Output (`submit_output`), Explicit Completion (`report_outcome`) & Runtime-Verified Evidence Gates

1. **`submit_output` Runtime Draft 2020-12 JSON Schema Subset Validator (Fail-Closed):**
   ```blood
   namespace orch.core

   @derive(Eq, Show, std.Json)
   pub struct SchemaViolation {
       /// RFC 6901 JSON Pointer to the offending instance location (e.g. "/items/2/count").
       pub instance_path: str,
       /// Violated Draft 2020-12 keyword (e.g. "type", "required", "additionalProperties").
       pub keyword: str,
       pub message: str,
   }

   pub fn validate_schema_definition(schema: std.json.Value) -> () fails { Vec<SchemaViolation> }
   pub fn validate_json_schema(schema: std.json.Value, instance: std.json.Value) -> () fails { Vec<SchemaViolation> }
   ```
   - **Supported Keywords (Exact Allow-List):** `type` (`null|boolean|integer|number|string|array|object` + type arrays), `enum`, `const`, `properties`, `required`, `additionalProperties` (bool or subschema), `items`, `prefixItems`, `minItems`/`maxItems`, `minLength`/`maxLength`, `minimum`/`maximum`/`exclusiveMinimum`/`exclusiveMaximum`, `anyOf`/`oneOf`/`allOf`, `$defs` + local `#/$defs/...` `$ref`, plus non-validating annotations (`title`, `description`, `default`, `$schema`, `$comment`).
   - **Fail-Closed Unsupported Keyword Rejection at Creation Time:** `validate_schema_definition` runs under lock when `DelegateTask` or `SubmitMessage` supplies `output_schema_json`. Unsupported keywords (`pattern`, `format`, `patternProperties`, `dependentRequired`, `if`/`then`/`else`, `not`, remote `$ref`) fail immediately with `ToolFailureCode.InvalidInput`.
   - **Safety Caps:** Iterative `$ref` cycle worklist rejects unguarded cycles; nesting depth `<= 32`; size `<= 64 KiB`. Validation failures truncate to `<= 2_000` bytes at `str.floor_char_boundary`. If a run with `output_schema_json` ends without valid `submitted_output_json`, finalization injects one bounded correction steer (default 1) or fails with `failure_code = "missing_structured_output"`.
2. **Explicit Completion Protocol (`report_outcome`, R01/R14/R17 P3, `F-11`, `N-06`):**
   - Workers call `report_outcome` with wire-safe `AgentOutcomeReport { kind: AgentOutcomeKind (Done | Partial | Blocked | Failed | Cancelled | NeedsDecision), summary, remaining, evidence: Vec<AgentEvidence>, follow_ups }`. Lowering rejects runtime-only kinds (`Stuck`, `EndedWithoutReport`) at decode time, unconditionally stamps `Provenance.ClaimedByAgent` on all agent evidence, and leaves `attempt_id: None` for `StoreWriter` to bind from `runs.active_attempt_id` (`N-06`).
   - If a delegated child exits normally without calling `report_outcome`, finalization records `OutcomeKind.EndedWithoutReport` (never silently fabricating `Done`!).
   - **Strict Provenance Separation (R20 P4 / R25 G4):** Every evidence item in `OutcomeReport` carries `Provenance`:
     - Agent-authored claims are tagged **`Provenance.ClaimedByAgent`** (displayed distinctly from verified facts and NEVER allowed to satisfy a required review/landing gate!).
     - Only host-executed `EffectKind.HostCheckRun` commands (configured via `DelegateTask.checks` or repo-approved check profiles) write **`check_receipts`** rows tagged **`Provenance.ObservedByRuntime`**, bound to the exact workspace `subject_ref` (git tree OID / Zonda snapshot revision). Any subsequent file edit changes `subject_ref` and automatically invalidates prior receipts!

### 6.6 `QueuedRunOrder`: 3-Lane Sparse Ordering, `QueueFull` Refusal & Typed `FollowUpIntent` Steering

Replacing JS floating-point `0.5` midpoints with exact `i64` arithmetic (`QueuedRunOrder.ts:11-110`):

```blood
namespace orch.core

pub const QUEUE_GAP: i64 = 2_000_000
pub const STEER_OFFSET: i64 = 1_000_000

/// Position for appending a normal run to its lane given 1-based monotonic ordinal.
/// NOTE (DEF-03 / R23): ZERO `@budget` on production functions; zero-alloc enforced in test wrappers (§10.4).
pub fn last_queue_position(ordinal: i64) -> i64 {
    ordinal * QUEUE_GAP
}

/// Position for inserting a steer/priority item directly after `after_ordinal`
/// without renumbering existing rows.
pub fn steer_queue_position(after_ordinal: i64, item_ordinal: i64) -> i64 {
    after_ordinal * QUEUE_GAP + STEER_OFFSET + (item_ordinal % STEER_OFFSET)
}

/// Computes the new sparse integer position for `MoveQueuedRun` (`QueuedRunOrder.ts:46-73`).
/// Returns `.None` only if `after_pos` and `before_pos` have no integer strictly between them,
/// signalling `StoreWriter` to re-space that lane's queued rows by `QUEUE_GAP` in one TX.
pub fn move_queued_run_position(after_pos: Option<i64>, before_pos: Option<i64>) -> Option<i64> {
    match (after_pos, before_pos) {
        (.Some(lo), .Some(hi)) => if hi - lo > 1i64 { .Some(lo + (hi - lo) / 2i64) } else { .None },
        (.None, .Some(hi)) => .Some(hi - QUEUE_GAP),
        (.Some(lo), .None) => .Some(lo + QUEUE_GAP),
        (.None, .None) => .Some(QUEUE_GAP),
    }
}
```

- **Queue Overflow Refusal (`QueueFull`, NEVER Silent Eviction; R08 P6 / Anti-Pattern R-09):** If a thread's queued run count reaches `cfg.max_queued_runs_per_thread` (default `64`), `SubmitMessage` returns `Disposition.RejectedQueueFull` (`CommitOutcome.RejectedWithoutReceipt`)—never silently dropping older user messages.
- **Typed `FollowUpIntent -> Disposition` Matrix (R07/R13/R20 §3.4):**
  | `FollowUpIntent` | When Thread Is Idle | When Thread Is Active (`supports_steer = true`) | When Thread Is Active (`supports_steer = false`) |
  |---|---|---|---|
  | `Steer` | Starts immediately (`StartedNow`) | Enqueues `ProviderTurnSteer` (`SteeredLive`) | Refuses (`InvalidState`: steer unsupported) |
  | `SteerOrQueue` | Starts immediately (`StartedNow`) | Enqueues `ProviderTurnSteer` (`SteeredLive`) | Enqueues in `Message` lane (`Queued`) |
  | `Queue` | Starts immediately if queue unheld (`StartedNow`), else `Queued` | Enqueues in `Message` lane (`Queued`) | Enqueues in `Message` lane (`Queued`) |
  | `InterruptNow` | Starts immediately (`StartedNow`) | Interrupts active run + starts at front (`InterruptedAndStarted`) | Interrupts active run + starts at front (`InterruptedAndStarted`) |
- **Full Queue Manipulation & Captured Modes (R20 §3.4, `F-13`):** Humans can `MoveQueuedRun`, `BeginQueuedRunEdit` (locks row against drain via `queue_held = 1, hold_reason = HoldReason.UserEditing`) → `EditQueuedRun` (CAS on `expected_sequence`) → `EndQueuedRunEdit`, `CancelQueuedRun`, `PromoteQueuedRun`, and `HoldQueue { held }` (sets thread-level `threads.queue_paused = 1` / `0`, skipping queue drain without mutating individual per-run `hold_reason`). Every queued run snapshots its **captured `requested_modes` / `requested_model` at enqueue time** so editing thread defaults later never silently elevates a queued turn's permissions.
- **3-Way Lane Selection (Skipping `queue_held = 1`):**
  1. Within each lane (`Completion`, `Notification`, `Message`), select head unheld queued run (`status = 'queued' AND queue_held = 0`) ordered by `(queue_position ASC, requested_at ASC, run_id ASC)` via non-partial `idx_runs_queued_by_thread_lane`.
  2. Across the up-to-3 lane heads, pick smallest `requested_at` (tie-breaker: `Completion < Notification < Message`, then `run_id ASC`).

### 6.7 Under-Lock Gates, Question Escalation, Stop-Safe Cascade (Global `stop_seq`), Join Groups & Decision Gates

1. **Exact Under-Lock Order (Receipt Lookup BEFORE Gates; `T3/Orchestrator.ts:20610-20720`):**
   Under `threadLock(thread_id)`, `CommitCommand` executes in strict order:
   1. **Receipt lookup** by `command_id` (replay if `payload_hash` matches; `Conflict` if mismatch).
   2. **`AuthContext`, `HumanAuthority`, `automation_paused`, `BudgetScope` & domain gates:** verify `CapabilityProfile`, mode ceilings, budget latch/headroom, `QueueFull`, delegation depth cap, active fan-out cap (`32/parent`, `64/root`), live question gate, **caller/ancestor `stop_requested` check**, `IsolationKind` / `CheckpointProviderKind` / `Ext` registration, and `output_schema_json` keyword/cycle validation. Refusals return `CommitOutcome.RejectedWithoutReceipt`.
   3. **Receipt reservation & 5-artifact atomic commit**.
2. **`DelegatedTaskQuestionReactor` (`UserQuestion` ONLY; `T3/DelegatedTaskQuestionReactor.ts:132,193`):**
   - Escalation applies **strictly to `RuntimeRequestKind.UserQuestion`**. `Approval` and `SecretRequest` NEVER escalate to a parent model—they route exclusively to `Principal.Human` (`HumanAuthority`, §9.1).
   - Child releases child lock → acquires parent lock → marks child task `WaitingForInput` + `escalated_to_thread_id = parent_thread_id` → wakes blocked `mode: "wait"` (upgrading `completion_wake = Always`) or emits parent notification.
3. **Stop-Safe Cascading Cancellation, Principal-Gated Stop Clearing & Global `stop_seq` (DEF-07, DEF-08, B5, B7):**
   - Cancelling a parent run or calling `task_cancel` walks all currently known descendant threads via iterative BFS over `idx_threads_parent`, and inside the **same atomic cascade transaction** (at event sequence `S_stop`):
     1. Increments `threads.stop_epoch += 1` and sets **`threads.stop_requested = 1`** on target and every descendant thread.
     2. Moves all `Pending` and `Claimed` delegated tasks of stopped cohorts to `Disposed` (except `keep_open_on_stop = 1`, B5).
     3. Sets `runs.interrupt_requested = 1` on live runs, cancels queued runs, enqueues `ProviderTurnInterrupt` and `DelegatedTasksStop` (`REPLAY_SAFE`) stamped with **`target_stop_seq = S_stop`** (global monotonic event sequence, fixing DEF-07 where per-thread `stop_epoch` disagreed across descendants!).
     4. **NEVER cancels `EffectKind.ObligationUndo` rows** (stop-exempt cleanup sagas, R16 P1).
   - **Principal-Gated Stop Clearing (DEF-08):** ONLY **`Principal.Human`** (`SubmitMessage`, `ReleaseHeldRun`) OR an authorized parent follow-up (`DelegateTask { reuse_child_thread_id }`) may clear `threads.stop_requested = 0` when **no ancestor** has `stop_requested = 1` (or `Deleting`/`Deleted`). **`Principal.System` (schedules/heartbeats) and `Principal.Peer` are REFUSED while `stop_requested = 1`!** Clearing atomically bumps `stop_epoch += 1` and stamps the new run with `created_at_stop_seq = S_new` (`> S_stop`), so any delayed `DelegatedTasksStop` rescan ignores all descendant runs with `created_at_stop_seq > target_stop_seq`!
4. **Real Join Groups (`spawn_groups`, R01/R17 P1, I-14):**
   - `spawn_groups` tracks first-class barrier groups with `join_kind = Each | All | Any | Quorum { k }`, `cancel_losers: bool`, optional `start_after_group_id` (next wave starts only when predecessor group becomes `satisfied`), and a **mandatory `deadline_at`** (populated from `JoinSpec.deadline_ms`; no unbounded waits, I-14, `F-12`).
   - Every member child settlement atomically updates `spawn_groups`:
     - **`All`:** `satisfied` when all expected members succeed; `unsatisfiable` immediately on first terminal failure (unless optional).
     - **`Any` / `Quorum(k)`:** `satisfied` as soon as `k` (1 for `Any`) valid members succeed; if `cancel_losers == 1`, atomically enqueues `DelegatedTasksStop` for remaining running siblings! `unsatisfiable` as soon as `succeeded + remaining_live < k`.
     - **`Deadline`:** `DueHintScheduler` fires `FireDueTimersAndWaits` at `deadline_at` → marks `status = 'expired'`, cancels stragglers if `cancel_losers == 1`, and wakes parent cohort once with partial results.
5. **Attributed Decision Gates (`decision_gates`, R01/R17 P6):**
   - A task or coordinator can call `Command.OpenDecisionGate { question, options_json, human_only, expires_at, on_expiry: StayBlocked | Deny | UseDefault }` (creating a `decision_gates (status = 'pending')` row, holding `work_state = Working`, and opening a high-priority `attention_items` card if `human_only = 1`).
   - `Command.ResolveDecisionGate` requires `HumanAuthority` when `human_only = 1`, records `(resolved_by_kind, resolved_by_id, resolution_json)`, marks `status = 'resolved'`, resolves the attention item, and wakes the blocked thread. On `expires_at`, `DueHintScheduler` applies `on_expiry` (notice: **`UseDefault` is forbidden when `human_only = 1`**, fail-closed!).

### 6.8 Durable Workspace Lifecycle: `IsolationProvider`, Saga `Obligations` (`StepPermit`), Inspect-Before-Reclaim (`ExitProof`) & Resource Leases (DEF-14, R02/R05/R07/R16/R18)

Workspace preparation and teardown are **never** run inline inside a command handler or blindly deleted on thread close. Every side effect follows the **Saga Undo Ledger (`obligations`)** + **Inspect-Before-Reclaim (Refuse-on-Dirty)** protocol:

```blood
namespace orch.runtime

@derive(Eq, Show)
pub enum IsolationError {
    UnknownProvider { kind: str },
    InvalidPath { path: str, reason: str },
    PrepareFailed { message: str },
    InspectFailed { message: str },
    DirtyWorkspaceRefused { risk_digest: str },
    RemoveFailed { message: str },
    ScriptDigestMismatch { expected: str, actual: str },
    Busy { message: str },
}

@derive(Eq, Show, std.Json)
@std.Json(rename_all: "snake_case", deny_unknown_fields)
pub enum WorkspaceLocality {
    Local,
    Remote { environment_id: EnvironmentId },
}

@derive(Eq, Show, std.Json)
@std.Json(deny_unknown_fields)
pub struct ProvisionStep {
    pub argv: Vec<str>,            // argv-only (NEVER shell string interpolation!)
    pub sha256_digest: str,        // MUST match repo-approved script digest (R18 P5)
    pub timeout_ms: u64,
}

@derive(Eq, Show, std.Json)
@std.Json(deny_unknown_fields)
pub struct IsolationSpec {
    pub workspace_id: WorkspaceId,
    pub kind: IsolationKind,
    pub locality: WorkspaceLocality,
    pub base_ref: Option<str>,
    pub project_root: str,
    pub thread_id: ThreadId,
    pub lock_token: str,           // pre-committed in `isolation_workspaces` BEFORE `git worktree add`
    pub provision_steps: Vec<ProvisionStep>,
    pub reflink_copy_paths: Vec<str>, // fast CoW copy (e.g. `.env.local`, build caches)
}

// Note (`F-04`): `IsolationHandle` is declared in `namespace orch.core` (§3.2) so `orch.store`
// (`EffectSettlement.IsolationPrepared`) never depends upward on `orch.runtime`.

@derive(Eq, Show, std.Json)
pub struct WorkspaceInspect {
    pub dirty_tracked: u32,
    pub untracked_files: u32,
    pub unpushed_commits: u32,
    pub head_oid: Option<str>,
    pub risk_digest: str,          // SHA-256 over dirty/unpushed summary; must match `DeleteThread.expected_risk_digest`
}

@derive(Eq, Show, std.Json)
pub struct RemovalProof {
    pub discarded_risk_digest: Option<str>, // Some(risk_digest) iff human confirmed discard_uncommitted
    pub archived_at: Option<EpochMs>,
    pub removed_path: str,
}

/// Sealed linear removal witness (`F-10`, `N-02`, R18 P1):
/// - `StepPermit` is sealed in `orch.store` (§4.4, `priv` fields, preventing foreign field retargeting),
///   minted post-COMMIT by `WriteReq.MintObligationPermit`, and consumed by `IsolationProvider.prepare`
///   via `StepPermit.redeem`; the durable `held` / `undone` / `stuck` transition is recorded by
///   `SettleEffect`, keyed by `obligation_id`.
/// - `ExitProof` is sealed in `orch.runtime` (`priv` fields, preventing foreign field retargeting),
///   minted ONLY by `orch.runtime`'s cleanup worker when `IsolationProvider.inspect` proves the
///   workspace is clean (`dirty_tracked == 0 && untracked_files == 0 && unpushed_commits == 0`),
///   OR when a human explicitly confirms `discard_uncommitted == true` matching `inspect.risk_digest`,
///   and consumed by `IsolationProvider.remove` via `ExitProof.redeem`!
pub linear struct ExitProof {
    priv workspace_id: WorkspaceId,
    priv confirmed_risk_digest: Option<str>,
}

/// Home-namespace consuming discharge for `ExitProof` (`F-10`, `N-02`).
pub fn ExitProof.redeem(move proof: ExitProof) -> (WorkspaceId, Option<str>) {
    let ExitProof { workspace_id, confirmed_risk_digest } = move proof
    (workspace_id, confirmed_risk_digest)
}

pub shareable service IsolationProvider {
    fn supports(kind: IsolationKind) -> bool
    fn prepare(spec: IsolationSpec, move permit: orch.store.StepPermit) -> IsolationHandle fails { IsolationError }
    fn inspect(handle: IsolationHandle) -> WorkspaceInspect fails { IsolationError }
    fn mark_removing(handle: IsolationHandle) -> () fails { IsolationError }
    fn remove(handle: IsolationHandle, move proof: ExitProof) -> RemovalProof fails { IsolationError }
    fn archive(handle: IsolationHandle) -> () fails { IsolationError }
    fn restore(handle: IsolationHandle) -> () fails { IsolationError }
}
```

- **Async Durable `IsolationPrepare` & Saga `Obligations` (DEF-14 / R16 P1):**
  1. `DelegateTask` with `IsolationKind.GitWorktree` / `Host` inserts `isolation_workspaces (status = 'preparing', lock_token = <fresh>)` + an `obligations (state = 'intended')` row + `EffectKind.IsolationPrepare` (`Housekeeping`) + `EffectKind.ProviderTurnStart` (`Turns`) in the **same TX**. Causal per-thread FIFO guarantees `ProviderTurnStart` cannot run until `IsolationPrepare` settles `ready`!
  2. Before touching disk, the worker mints `StepPermit` post-COMMIT (`WriteReq.MintObligationPermit`) and passes `move permit` to `IsolationProvider.prepare`.
  3. On failure or cancellation mid-provisioning, `AbortObligationScope` flips live `obligations` to `undoing` and enqueues stop-exempt `EffectKind.ObligationUndo` rows in reverse ordinal order.
  4. On startup recovery, `orch:` worktree lock tokens present on disk without a matching `isolation_workspaces` or live `obligations` row are swept deterministically.
- **Inspect-Before-Reclaim / Refuse-on-Dirty (`ExitProof`, R02/R05/R07/R18 P1):** `WorktreeCleanup` / `DeleteThread` **NEVER** calls `remove` blindly and **NEVER** auto-commits dirty/untracked files into Git (preventing huge untracked build/media blobs from bloating `.git/objects`). `inspect` computes `WorkspaceInspect { dirty_tracked, untracked_files, unpushed_commits, risk_digest }`:
  - If `inspect` fails OR any dirty tracked files, untracked files, or unpushed commits exist AND `discard_uncommitted == false`, cleanup **refuses deletion** (`DirtyWorkspaceRefused`), leaves the workspace safely untouched on disk, emits `workspace.remove_refused`, and opens an `attention_items` card showing the dirty/unpushed summary + `risk_digest` so the human can inspect, keep, or explicitly confirm discard.
  - Only when `inspect` proves the workspace is clean (`0` dirty, `0` untracked, `0` unpushed) OR the human explicitly confirms `discard_uncommitted == true` with `expected_risk_digest == inspect.risk_digest` (preventing TOCTOU discard of newly edited files) may `orch.runtime` mint `ExitProof` and call `IsolationProvider.remove`.
- **Digest-Approved Provision Scripts & Resource Leases (R18 P5/P6):**
  - Repo setup/teardown scripts execute strictly as **`argv` arrays** (never `sh -c` interpolation) and ONLY after `sha256(script)` matches a human-approved digest stored per project (`ScriptDigestMismatch` fails closed on tampered repos).
  - `resource_leases (pool, slot, workspace_id)` allocates deterministic conflict-free host resource slots (e.g., dev-server port blocks `31000 + slot*10`, GPU encoder slots, exclusive project locks) bound to `workspace_id` and released atomically on teardown or `ObligationUndo`.

### 6.9 Provider-Agnostic MCP Surface (`CoreToolId`, `@derive(std.JsonSchema)`, Fixed Session Tool List & Upgraded `HostTools`)

`orch.mcp` layers on vendored Blood `0.0.25` `pkg/mcp` and `pkg/jsonrpc` (`caps: []`) and strictly separates **core orchestration tools** from **host-registered tools**:

```blood
namespace orch.mcp

/// Strictly core orchestration tools ONLY (9 core + 2 deferred + 2 discovery; zero host tools baked in).
@derive(Copy, Eq, Hash, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum CoreToolId {
    DelegateTask,
    TaskStatus,
    TaskCancel,
    PendingRequest,
    OrchestratorCapabilities,
    SubmitOutput,
    ReportOutcome,
    WaitFor,
    Artifact,
    // Deferred core tools (`VIS_DEFERRED`):
    ReportProgress,
    MessageTask,
    // Discovery tools:
    ToolSearch,
    ToolCall,
}

/// Bitmask controlling visibility in `tools/list` (listing-only hiding).
pub const VIS_ROOT: u32         = 1u32 << 0
pub const VIS_SUBAGENT: u32     = 1u32 << 1
pub const VIS_DEFERRED: u32     = 1u32 << 2
pub const VIS_PLAN_ALLOWED: u32 = 1u32 << 3

@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum ToolEffect {
    ReadOnly,
    IdempotentWrite,
    AtMostOnce,      // requires pre-exec journal intent; never auto-retried on crash
}

/// Closed failure code set returned in structured MCP error envelopes.
@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum ToolFailureCode {
    InvalidInput,
    UnknownTool,
    UnauthorizedMode,
    BudgetExhausted,
    AutomationPaused,
    QueueFull,
    DepthLimitExceeded,
    FanOutLimitExceeded,
    OutputSchemaMismatch,
    ThreadNotFound,
    TaskNotFound,
    ProviderUnavailable,
    Conflict,
    InternalError,
}

@derive(Eq, Show, std.Json)
pub struct ToolDescriptor {
    pub name: str,
    pub description: str,
    /// Generated at compile time via `@derive(std.Json, std.JsonSchema)` where possible (R23 P3).
    pub input_schema_json: str,
    pub visibility_mask: u32,
    pub effect_class: ToolEffect,
    /// Required capability bitmask checked against caller's `CapabilityProfile` (§9.1).
    pub required_caps: u32,
}

@derive(Eq, Show, std.Json)
pub struct ToolFailure {
    pub code: ToolFailureCode,
    pub message: str,
    /// Actionable recovery hint for agent/caller (e.g. "Pass expected_version=4 or call artifact(read)").
    pub hint: Option<str>,
    pub details_json: Option<str>,
}

@derive(Eq, Show)
pub struct ToolCallContext {
    pub caller: AuthContext,
    pub call_id: str,
    pub idempotency_key: Option<str>,
    pub timeout_ms: u64,
}

@derive(Eq, Show, std.Json)
@std.Json(tag: "provenance", rename_all: "snake_case")
pub enum ToolOutcome {
    /// Host-verified factual result (may back `ObservedByRuntime` evidence).
    Verified { body_json: str, spilled_artifact: Option<ArtifactRef> },
    /// Opaque / external result (cannot satisfy verified evidence gates alone).
    Unverified { body_json: str, spilled_artifact: Option<ArtifactRef> },
}

/// Pluggable host extension port for non-orchestration tools (e.g., Zonda timeline/media/secret tools).
/// Dispatched through the exact same `AuthContext`, `CapabilityProfile`, Policy Engine, and JSON-guard gates.
pub shareable service HostTools {
    fn descriptors(caller: AuthContext) -> Vec<ToolDescriptor>
    fn invoke(ctx: ToolCallContext, name: str, args_json: str) -> ToolOutcome fails { ToolFailure }
}
```

- **Prompt-Cache-Preserving Fixed Tool List (R13/R22 P5):** `tools/list` returns a **deterministic, alphabetically sorted, fixed** set of non-deferred tools for the entire lifetime of a provider session (never mutating tool order or injecting/removing tools mid-session, which invalidates Anthropic/OpenAI prompt caches!). Dynamic host/deferred tools are accessed through `tool_search` and `tool_call` whose schemas never change.
- **Version-Matched Guides (R01/R11):** `orchestrator_capabilities` includes a `guide_version` matching the exact running binary version so agent prompts and tool docs never drift from live schemas.
- **Automatic `> 8 KiB` Spill on `ToolOutcome` (I-15):** Any tool response `> 8 KiB` spills to a `thread`-scope artifact and returns a bounded summary + `ArtifactRef` so a single huge log output cannot poison the context window.

### 6.10 Attention/Triage Control Plane, Scoped Artifact Blackboard & Durable Model-Free Waits (R05/R10/R16/R20/R22)

1. **Durable Attention / Triage Projection (`attention_items`, R05 P1, R10 P2, R20 P1):**
   Every operator-facing blocker across the entire fleet is projected atomically inside `StoreWriter` into `attention_items` (with rank `0` highest → `4` lowest):
   - **Rank 0 (`Urgent`):** `SecretRequest`, `Approval` (`OpaqueShell` / `Irreversible`), `HumanOnly` `DecisionGate`, `BudgetExhausted` on foreground thread.
   - **Rank 1 (`ActionRequired`):** `Approval` (standard), `UserQuestion` (root/unanswered), `HeldRunReview` (`OutcomeUnknown` / crash), `AnswerUndeliverable` (`DEF-09`), `StuckObligation` (`ObligationUndo` failed).
   - **Rank 2 (`ReviewReady`):** `ReviewGatePending` (finished work with unapproved diff / failed `HostCheckRun`), `StuckSuspected` (`ProgressGuard` / `ActivityProbe.Unknown`), `FailedEffect` dead-letter.
   - **Rank 3 (`Attention`):** `ChildAttentionOnly` failure/block, `AutomationPaused` notice.
   - **Rank 4 (`Unread`):** Completed root thread where `threads.last_sequence > threads.seen_sequence` (`F-12`; shared across desktop/CLI/mobile clients via `MarkSeen` / `MarkUnread`).
   - **Flicker Debounce (`2 s`):** Transient items set `notify_after = opened_at + 2_000 ms`; if resolved before `notify_after` (e.g. a fast auto-approved or quickly-answered step), zero desktop/push notification fires!
   - **Authoritative Resolution (`may_resolve`):** Items resolve **only** when their underlying durable source resolves (`runtime_requests.answer_delivery = 'delivered'`, `decision_gates.status = 'resolved'`, `runs.queue_held = 0`, `effect_outbox.resolved_at IS NOT NULL`, `MarkSeen`, or explicit human `DismissAttention` / `SnoozeAttention`).
2. **Scoped Artifact Registry / Blackboard (`artifacts` / `artifact_versions` / `artifact_pins` / `board_cursors`, R12/R17/R22 P3):**
   - **3 Scopes:** `thread` (private scratch/spills), `root` (shared blackboard across a root thread and all its descendants), `project` (durable project memory — **human-only promotion via `PromoteArtifact`**, never agent-writable directly, preventing prompt-injected persistent poisoning!).
   - **CAS Versioning & Deduplication:** `PublishArtifact` enforces `expected_version == head_version` (optimistic CAS) and stores content-addressed blobs in `artifact_blobs (sha256)` (`<= 256 KiB` inline BLOB; `> 256 KiB` content-addressed file outside SQLite so `orch.db` stays small).
   - **Delta Reads (`board_cursors`):** `artifact(action: "list", since_cursor: true)` returns only versions updated since `(thread_id, scope_kind, scope_id)`'s last `seen_seq`, advancing `board_cursors` atomically.
   - **Pin-Protected GC:** `artifact_pins` protects blobs referenced by `task_input`, `task_result`, `transfer`, `compaction`, or `message`; `PruneUnpinnedArtifacts` deletes only unpinned non-head versions older than cutoff and orphaned blobs `> 1 h` old.
3. **Durable Model-Free Waits (`durable_waits` + `durable_signals`, R16 P3):**
   - `wait_for` commits a `durable_waits` row (`timer | signal | join`, `state = 'armed'`, mandatory `due_at`), adds a `durable` `thread_holds ('wait:<wait_id>')` row (keeping `work_state = Working`), and ends the current LLM turn cleanly—consuming **0 tokens** while waiting hours for a CI build, deploy, timer, or human signal!
   - When `DeliverSignal` (Human/System only, `<= 64 KiB`, wrapped as `UntrustedText` on wake!) matches a waiting `signal_name`, or `spawn_groups` settles, or `DueHintScheduler` fires `due_at`: `StoreWriter` marks `durable_waits.state = 'fired'` (or `'timed_out'`), releases the `thread_holds` row, and enqueues one `QueueLane.Notification` wake run atomically.

---

## 7. Provider Adapter Protocol & Session Lifecycle

### 7.1 Zero-`dyn` `shareable service`, Request/Event Contracts & `ProviderMux`

T3 Code's provider layer constructs ~40 closures per adapter flavor (`RunExecutionServiceV2StartRootRunInput`, `ProviderAdapterShape`). In Blood `0.0.25` (zero `dyn`, zero stored capturing closures), multi-provider polymorphism is modeled cleanly with:
1. A **`shareable service ProviderAdapter`** port,
2. A **`ProviderMux` layer** (closed `AdapterKind` enum dispatching by `ProviderInstanceId` on `capabilities` / `open_session`, and by `SessionHandleId` on all subsequent session methods) composed at the host root so ACP, Claude, Codex, ReplayFake, and host adapters can all be live simultaneously for cross-provider delegation, and
3. Value-typed `ProviderCapabilities` (non-`Copy` because it embeds open `DriverKind`) + closed `ProviderEvent`, `ProviderError`, and request DTO structs.

```blood
namespace orch.runtime

// Note (`F-04`): `SelectionTransitionSupport`, `ContextCapabilities`, `ProviderCapabilities`,
// and `RuntimeRequestOpenPayload` are declared in `namespace orch.core` (§3.2) so `orch.core`
// and `orch.store` never depend upward on `orch.runtime`.

@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum ActivityProbe {
    Active,
    Idle,
    /// `Unknown` NEVER triggers auto-kill; opens a `StuckSuspected` attention item (§5.9).
    Unknown,
}

@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum NativeChildPolicy {
    Disabled,
    ObserveOnly,
    Bounded { max_children: u32 },
}

/// Deliberately omits `@derive(Show)` and `@derive(Eq)` (`F-05` — `std.Redacted<str>` has no `Eq`)
/// and stores `mcp_session_token` as `std.Redacted<str>` so bearer credentials can NEVER leak
/// into logs, crash dumps, or assertions (DEF-06 / R23).
pub struct OpenSessionReq {
    pub provider_instance_id: ProviderInstanceId,
    pub thread_id: ThreadId,
    pub provider_thread_id: ProviderThreadId,
    pub model_selection: ModelSelection,
    pub execution_modes: ExecutionModes,
    pub native_child_policy: NativeChildPolicy,
    pub workspace_root: str,
    pub resume_native_thread_ref: Option<str>,
    pub mcp_session_token_env_key: Option<str>,
    pub mcp_session_token: Option<std.Redacted<str>>,
    pub launch_patch_json: Option<str>, // additive `ExtensionHost` launch patch (§8.5)
}

@derive(Eq, Show)
pub struct StartTurnReq {
    pub run_id: RunId,
    pub attempt_id: AttemptId,
    pub prompt: str,
    pub attachments_json: Option<str>,
    pub handoff_summary_text: Option<str>,
    pub execution_modes: ExecutionModes,
    pub output_schema_json: Option<str>,
    /// Optional ACP v2 `idempotencyKey` (only honored on adapters advertising native dedupe; §7.3).
    pub provider_idempotency_key: Option<str>,
}

@derive(Eq, Show)
pub struct SteerTurnReq {
    pub run_id: RunId,
    pub provider_turn_id: ProviderTurnId,
    pub steer_item_id: TurnItemId,
    pub message: str,
}

@derive(Eq, Show)
pub struct CompactionCutPoint {
    pub through_run_id: RunId,
    pub native_cut_ref: Option<str>,
    pub summary_text: str,
}

@derive(Eq, Show)
pub enum ProviderError {
    /// Provider explicitly refused BEFORE executing the prompt (the ONLY error that may
    /// safely rewind/retry if `prompt_dispatched_at` was already committed; S6-2).
    RefusedBeforePrompt { code: str, message: str, retryable: bool },
    /// Transport died after prompt bytes crossed stdin; delivery is unknown (NEVER auto-retries).
    OutcomeUnknown { message: str },
    /// Persisted `native_thread_ref` could not be loaded on resume.
    NativeSessionLoadFailed { native_ref: str, message: str },
    InterruptTimeout { elapsed_ms: u64 },
    SteerDeclined { reason: str },
    RateLimited { retry_after_ms: Option<i64>, message: str },
    AuthFailed { message: str },
    /// Transport dropped. Safe to retry ONLY before `prompt_dispatched_at`; once
    /// `prompt_dispatched_at IS NOT NULL`, MUST be treated as `OutcomeUnknown` (never retried; S6-2).
    TransportClosed { message: str },
}

@derive(Eq, Show)
pub enum ProviderEvent {
    PromptAccepted { provider_turn_id: ProviderTurnId, native_turn_ref: Option<str> },
    TextDelta { item_id: TurnItemId, kind: TurnItemKind, utf8_chunk: str },
    ToolCallStarted { item_id: TurnItemId, call_id: str, tool_name: str, args_json: str },
    ToolCallOutputChunk { call_id: str, stream: str, chunk: str },
    ToolCallFinished { item_id: TurnItemId, call_id: str, ok: bool, summary_json: str },
    SteerDelivered { steer_item_id: TurnItemId },
    SteerDeclined { steer_item_id: TurnItemId, reason: str },
    RuntimeRequestOpened { request: RuntimeRequestOpenPayload },
    RuntimeRequestCancelled { request_id: RequestId },
    UsageSnapshot {
        usage: ContextUsage,
        cost_microusd: Option<i64>,
    },
    UsageLimitHint { resume_at_ms: i64, reason: str },
    NativeChildWorkSnapshot { children: Vec<NativeChildRun> },
    TurnCompleted { stop_reason: Option<str> },
    TurnInterrupted { reason: Option<str> },
    TurnFailed { error: ProviderError },
}

/// Closed dispatch tag for multi-provider `ProviderMux` (`F-05`: derives `std.Json` for `ProviderInstanceConfig`).
@derive(Copy, Eq, Hash, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum AdapterKind {
    Acp,
    ClaudeCode,
    Codex,
    ReplayFake,
    HostAdapter,
}

/// Infallible must-consume return union for `ProviderAdapter.start_turn` (`F-01`, `N-02`, `N-05`).
/// Declared as a plain `pub enum` (not `linear enum`) so adapters in external packages can construct
/// variants directly, while still remaining must-consume because every variant carries a sealed linear
/// payload (`DispatchedRun` or `RefusedRun`) minted by consuming `move barrier: BarrierReceipt` via
/// `BarrierReceipt.into_dispatched` (once the first prompt byte crosses) or `BarrierReceipt.into_refused`
/// (provably nothing sent).
pub enum StartTurnOutcome {
    Started        { dispatched: orch.store.DispatchedRun },
    NotSent        { refused: orch.store.RefusedRun, retryable: bool, code: str, message: str },
    OutcomeUnknown { dispatched: orch.store.DispatchedRun, code: str, message: str },
}

pub shareable service ProviderAdapter {
    fn capabilities(instance_id: ProviderInstanceId) -> ProviderCapabilities fails { ProviderError }
    fn open_session(req: OpenSessionReq) -> SessionHandleId fails { ProviderError }
    /// Infallible post-barrier turn start (`F-01`): requires linear `BarrierReceipt` minted
    /// post-COMMIT by `WriteReq.RecordPromptDispatched` and returns must-consume `StartTurnOutcome`.
    fn start_turn(
        session: SessionHandleId,
        req: StartTurnReq,
        move barrier: orch.store.BarrierReceipt,
        event_sink: std.sync.Sink<ProviderEvent>,
    ) -> StartTurnOutcome
    fn steer_turn(session: SessionHandleId, req: SteerTurnReq) -> () fails { ProviderError }
    fn interrupt_turn(session: SessionHandleId, turn_id: ProviderTurnId) -> () fails { ProviderError }
    fn respond_request(session: SessionHandleId, req_id: RequestId, answer_json: str) -> () fails { ProviderError }
    /// Dedicated secret delivery method taking linear `std.crypto.Secret<std.bytes.Bytes>` (DEF-06 / R23).
    fn respond_secret_request(
        session: SessionHandleId,
        req_id: RequestId,
        move secret: std.crypto.Secret<std.bytes.Bytes>,
    ) -> () fails { ProviderError }
    fn fork_session(session: SessionHandleId, cut_ref: Option<str>) -> SessionHandleId fails { ProviderError }
    fn probe_activity(session: SessionHandleId) -> ActivityProbe fails { ProviderError }
    fn switch_model(session: SessionHandleId, sel: ModelSelection) -> () fails { ProviderError }
    fn apply_prepared_compaction(session: SessionHandleId, cut_point: CompactionCutPoint) -> () fails { ProviderError }
    fn close_session(session: SessionHandleId) -> () fails { ProviderError }
}
```

**`ProviderMux` Composition & Dispatch (`F-15`):**
The host composition root (e.g. `apps/zondad/orch` in Zonda, or the test harness in VM tests) instantiates `ProviderMux.Live(registry, adapters)` implementing `ProviderAdapter`:
- On `capabilities(instance_id)` and `open_session(req)`: looks up `ProviderInstanceId` in `ProviderInstanceRegistry` → resolves its `AdapterKind`, delegates to that concrete adapter, and records `SessionHandleId → AdapterKind` in `ProviderMux`'s mutex-protected `std.SecureMap<SessionHandleId, AdapterKind>`.
- On `fork_session(session, cut_ref)`: looks up the parent `SessionHandleId → AdapterKind`, delegates to that owning adapter, and **inserts the newly returned child `SessionHandleId → AdapterKind`** into `ProviderMux`'s map so all subsequent RPCs on natively forked sessions resolve cleanly.
- On `start_turn`, `steer_turn`, `interrupt_turn`, `respond_request`, `respond_secret_request`, `probe_activity`, `switch_model`, `apply_prepared_compaction`, and `close_session`: looks up `SessionHandleId → AdapterKind` and dispatches directly to the owning adapter (removing the mapping on `close_session`). Multiple providers (e.g., ACP + Claude + Codex) are live simultaneously with zero `dyn`.

### 7.2 `ProviderInstanceRegistry`, `ProviderSessionManager` & `decide_provider_session_transition`

1. **`ProviderInstanceConfig` & `ProviderInstanceRegistry` (B10):**
   Holds validated provider instance configs keyed by `ProviderInstanceId` inside a `std.SecureMap<ProviderInstanceId, ProviderInstanceConfig>` (seeded with `std.crypto.SipKey.random()`):
   ```blood
   namespace orch.runtime

   /// Strict operator configuration for one registered provider instance (`@std.Json(deny_unknown_fields)`, B10).
   @derive(Eq, Show, std.Json)
   @std.Json(deny_unknown_fields)
   pub struct ProviderInstanceConfig {
       pub instance_id: ProviderInstanceId,
       pub adapter_kind: AdapterKind,
       pub driver_kind: DriverKind,
       pub continuation_key: Option<str>,
       pub available: bool,
       pub executable_or_endpoint: str,
       pub default_model: str,
       pub allowed_models: Vec<str>,
       pub capabilities: ProviderCapabilities,
   }
   ```
2. **`decide_provider_session_transition` (Pure Severity-Combining Policy, `T3/ProviderSessionTransitionPolicy.ts:29-85`, B3):**
   Checks availability and continuation compatibility **first**, returns `CreateWithHandoff` when there is neither a live session nor a strong native ref (matching `T3/ProviderSessionTransitionPolicy.ts:37-39`), evaluates **every** changed dimension independently (never early-returning on one dimension while silently skipping a simultaneous runtime-mode privilege reduction or workspace change!), maps supported-without-strong-ref transitions to `CreateWithHandoff` (ONLY `SelectionTransitionSupport.Unsupported` maps to `Reject`), allows switching between two provider instances/accounts that share a continuation key via `RestartAndResume`, applies interaction-mode-only changes via `Reuse` on the next turn, and returns the **most severe** outcome (`Reject > CreateWithHandoff > RestartAndResume > SwitchModelInSession > Reuse`):

```blood
namespace orch.core

@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum TransitionRejectReason {
    TargetUnavailable,
    ModelTransitionUnsupported,
    ModeTransitionUnsupported,
    WorkspaceTransitionUnsupported,
}

@derive(Copy, Eq, Show)
pub enum SessionTransitionDecision {
    Reuse,
    SwitchModelInSession,
    RestartAndResume,
    CreateWithHandoff,
    Reject { reason: TransitionRejectReason },
}

/// NOTE (DEF-03 / R23): ZERO `@budget(max_heap_allocs: 0)` on production functions; zero-alloc
/// enforcement lives strictly on private test wrappers in `orch_core/policy_tests.blood` (§10.4).
priv fn decision_severity(d: SessionTransitionDecision) -> u8 {
    match d {
        SessionTransitionDecision.Reuse => 0u8,
        SessionTransitionDecision.SwitchModelInSession => 1u8,
        SessionTransitionDecision.RestartAndResume => 2u8,
        SessionTransitionDecision.CreateWithHandoff => 3u8,
        SessionTransitionDecision.Reject { .. } => 4u8,
    }
}

priv fn max_severity(a: SessionTransitionDecision, b: SessionTransitionDecision) -> SessionTransitionDecision {
    if decision_severity(b) > decision_severity(a) { b } else { a }
}

pub fn decide_provider_session_transition(
    caps: view ProviderCapabilities,
    target_available: bool,
    live_session_exists: bool,
    same_driver: bool,
    same_continuation_key: bool,
    same_instance: bool,
    same_model_and_options: bool,
    same_runtime_mode: bool,
    same_workspace: bool,
    has_strong_native_ref: bool,
) -> SessionTransitionDecision {
    // 1. Target availability check FIRST (fail closed).
    if !target_available {
        return SessionTransitionDecision.Reject { reason: TransitionRejectReason.TargetUnavailable }
    }
    // 2. Continuation compatibility check (same driver + same continuation key).
    // Two accounts/instances sharing a continuation key stay resumable instead of forcing handoff.
    if !same_driver || !same_continuation_key {
        return SessionTransitionDecision.CreateWithHandoff
    }
    // 3. No live session AND no strong native ref -> start a fresh session with handoff (B3).
    // (Matches T3 `ProviderSessionTransitionPolicy.ts:37-39`: never rejects a valid restart+change.)
    if !live_session_exists && !has_strong_native_ref {
        return SessionTransitionDecision.CreateWithHandoff
    }
    // 4. Base decision when a live session or strong native ref exists.
    let best: SessionTransitionDecision = if live_session_exists {
        SessionTransitionDecision.Reuse
    } else {
        SessionTransitionDecision.RestartAndResume
    }
    // 5. Evaluate EVERY changed dimension independently and take max severity:
    // In arms (a), (c), (d), "supported but no strong ref" maps to `CreateWithHandoff`;
    // ONLY `SelectionTransitionSupport.Unsupported` maps to `Reject` (B3).
    // (a) Model / options change (within same instance):
    if !same_model_and_options && same_instance {
        let d = match caps.model_switch_support {
            SelectionTransitionSupport.InSession if live_session_exists =>
                SessionTransitionDecision.SwitchModelInSession,
            SelectionTransitionSupport.InSession | SelectionTransitionSupport.RestartAndResume
                if has_strong_native_ref => SessionTransitionDecision.RestartAndResume,
            SelectionTransitionSupport.InSession
            | SelectionTransitionSupport.RestartAndResume
            | SelectionTransitionSupport.CreateWithHandoff =>
                SessionTransitionDecision.CreateWithHandoff,
            SelectionTransitionSupport.Unsupported => SessionTransitionDecision.Reject {
                reason: TransitionRejectReason.ModelTransitionUnsupported,
            },
        }
        best = max_severity(best, d)
    }
    // (b) Instance change (with compatible continuation):
    if !same_instance {
        let d = if has_strong_native_ref {
            SessionTransitionDecision.RestartAndResume
        } else {
            SessionTransitionDecision.CreateWithHandoff
        }
        best = max_severity(best, d)
    }
    // (c) Runtime mode change (privilege narrowing/widening is NEVER masked by another change):
    if !same_runtime_mode {
        let d = match caps.mode_switch_support {
            SelectionTransitionSupport.InSession if live_session_exists =>
                SessionTransitionDecision.Reuse,
            SelectionTransitionSupport.InSession | SelectionTransitionSupport.RestartAndResume
                if has_strong_native_ref => SessionTransitionDecision.RestartAndResume,
            SelectionTransitionSupport.InSession
            | SelectionTransitionSupport.RestartAndResume
            | SelectionTransitionSupport.CreateWithHandoff =>
                SessionTransitionDecision.CreateWithHandoff,
            SelectionTransitionSupport.Unsupported => SessionTransitionDecision.Reject {
                reason: TransitionRejectReason.ModeTransitionUnsupported,
            },
        }
        best = max_severity(best, d)
    }
    // (d) Workspace change:
    if !same_workspace {
        let d = match caps.workspace_switch_support {
            SelectionTransitionSupport.InSession if live_session_exists =>
                SessionTransitionDecision.Reuse,
            SelectionTransitionSupport.InSession | SelectionTransitionSupport.RestartAndResume
                if has_strong_native_ref => SessionTransitionDecision.RestartAndResume,
            SelectionTransitionSupport.InSession
            | SelectionTransitionSupport.RestartAndResume
            | SelectionTransitionSupport.CreateWithHandoff =>
                SessionTransitionDecision.CreateWithHandoff,
            SelectionTransitionSupport.Unsupported => SessionTransitionDecision.Reject {
                reason: TransitionRejectReason.WorkspaceTransitionUnsupported,
            },
        }
        best = max_severity(best, d)
    }
    // (e) Interaction mode change alone stays `Reuse` (applied on next turn).
    best
}
```

3. **Prompt-Cache Cold-Switch Advisory (`thread_context_state`, R22 P5):** Whenever `decide_provider_session_transition` resolves to `CreateWithHandoff` or `SwitchModelInSession` across different models while `thread_context_state.used_tokens > 50_000` and `now_ms < cache_expires_at`, the runtime emits a non-blocking `PromptCacheInvalidated` telemetry/UI notice (recording `last_miss_cause = 'model_switch'`) so operators and coordinators see the cold-cache cost before churning models mid-session.
4. **Generation-Fenced Uninterruptible Release (`ProviderSessionManager.ts:1282-1312, 2065-2193`):**
   - Every live session record in `ProviderSessionManager` carries a monotonically increasing `session_generation: u64` matching `provider_threads.generation`.
   - Before tearing down a session (`close_session`), the manager verifies `record.generation == expected_generation`, removes it from the active map under the session mutex, and invokes `adapter.close_session(handle)` inside `defer` (where Blood masks scope cancellation on sockets/waits, with a bounded `5 s` close timeout). Stale close calls with an outdated generation are safe no-ops and never close a replacement session.

### 7.3 ACP Adapter Blueprint (Scope 2 Session Supervisor + Idle/Active Actor + Priority Slot, B2 & B9)

Because `zonda.acp.AcpSession` is a **linear** type owning child stdio pipes (`pkg/acp/client.blood`), it cannot sit inside a `Shared<Mutex<Map<...>>>` across blocking I/O, and in Blood `0.0.25` a function like `open_session` cannot fork a background task that outlives its own lexical scope. Per Appendix A #5, B2, and B9 (compiler-verified in `b2-proto/src/main.blood`), the ACP adapter uses a **Scope 2 `SessionSupervisor` Task** owning all single-owner session actors plus an **Idle+Active Priority Slot**:

```blood
namespace orch.runtime

/// Out-of-band priority control slot bypassing the 32-entry command channel (B9).
/// Invariants:
///   - `close` ALWAYS wins over `interrupt_turn` (never overwritten by a later interrupt).
///   - `interrupt_turn` carries the exact target `ProviderTurnId` and ignores mismatches.
@derive(Eq, Show)
pub struct AcpPrioritySlot {
    pub close: bool,
    pub interrupt_turn: Option<ProviderTurnId>,
}

pub fn AcpPrioritySlot.request_close(mut slot: AcpPrioritySlot) {
    slot.close = true
}

pub fn AcpPrioritySlot.request_interrupt(mut slot: AcpPrioritySlot, turn_id: ProviderTurnId) {
    if !slot.close {
        slot.interrupt_turn = .Some(turn_id.clone())
    }
}

/// Commands queued on the 32-entry bounded `std.sync.Channel<AcpActorCmd>` to a session actor.
pub enum AcpActorCmd {
    StartTurn {
        req: StartTurnReq,
        event_sink: std.sync.Sink<ProviderEvent>,
        reply: std.sync.Sink<Result<(), ProviderError>>,
    },
    RespondRequest {
        request_id: RequestId,
        answer_json: str,
        reply: std.sync.Sink<Result<(), ProviderError>>,
    },
    SwitchModel {
        selection: ModelSelection,
        reply: std.sync.Sink<Result<(), ProviderError>>,
    },
}

/// Requests sent by `open_session` to the Scope 2 `SessionSupervisor` task (B2).
pub enum SessionSupervisorCmd {
    SpawnSession {
        req: OpenSessionReq,
        reply: std.sync.Sink<Result<SessionHandleId, ProviderError>>,
    },
    CloseAll,
}
```

1. **Scope 2 `SessionSupervisor` + `ActorStart` Handoff Channel (Compiler-Verified, B2):**
   - `SessionSupervisor` runs as a long-lived task in Scope 2 owning its own enclosing `scope { ... }`, a scope-lived `start_ch: std.sync.Channel<ActorStart>` handoff channel, `actor_tasks: Vec<Task<(), NoError>>`, and `live: std.SlotMap<LiveSessionRecord>` (`?Discard`).
   - `open_session(req)` sends `SessionSupervisorCmd.SpawnSession { req, reply }` over `sup_ch` and awaits the one-shot `reply` channel (never trying to `fork` a detached task from `open_session`).
   - On `SpawnSession`, the supervisor creates the session's `cmd_ch` (cap 32) and `priority: Shared<Mutex<AcpPrioritySlot>>`, sends `ActorStart { req, cmd_ch, priority }` into `start_ch`, forks `run_acp_actor_from_start(start_ch)` inside its own `scope`, records `{ cmd_sink, priority }` in `live`, and replies with `SessionHandleId`.
   - On Scope 2 drain (`sup_ch` closed), the supervisor's `defer` sets `slot.request_close()` AND `Sink.close(rec.cmd_sink)` on every live session, closes `start_ch`, drains & joins every `Task` in `actor_tasks` via `std.Vec.drain_with`, and releases `live` cleanly.
2. **Idle + Active Actor Loop, Priority Slot Precedence & 20 ms `next_item_within` Slices (`pkg/acp/client.blood:813`, B9):**
   - `close_session` sets `slot.request_close()` (`close = true`) AND closes the session's `cmd_sink`; `interrupt_turn(turn_id)` calls `slot.request_interrupt(turn_id)` (no-op if `slot.close == true`). Neither call can ever block behind a full 32-entry command channel.
   - **While idle (between turns):** The actor checks `priority` (`slot.close`) first, then waits via **`cmd_ch.recv_timeout(20_000_000u64)`** (20 ms slices). Closing `cmd_sink` wakes idle actors instantaneously, and even if only `slot.close = true` was written, the 20 ms slice checks `slot.close` and exits cleanly—guaranteeing shutdown with 30+ idle sessions never hangs!
   - **During an active turn:** Before every slice, the actor checks `priority`: (a) if `slot.close == true`, immediately terminates the turn/session (`Close` always beats `InterruptTurn`); (b) if `slot.interrupt_turn` is `Some(target)`: if `target == active_turn_id`, clears it and sends ACP `session/cancel`; if `target != active_turn_id`, discards the stale interrupt without stopping the active turn; (c) drains any non-blocking `RespondRequest` via `cmd_ch.try_recv()` (preserving any queued `StartTurn` in `deferred_cmds`); (d) polls **`AcpSession.next_item_within(mut s, 20_000_000u64)`** (20 ms slices — **NEVER** `next_event_within`, which silently declines permission requests as `PermissionDecision.Cancelled`!).
   - On `Close` or transport EOF, the actor terminates the child cleanly inside `defer` and consumes `AcpSession` via `AcpSession.close()`. Per-effect cancellation integrates with §5.1 (`race { EffectRace.Finished(...), { cancel_tok.wait(); EffectRace.Cancelled } }`) by calling `interrupt_turn(active_turn_id)` in the cancelled branch.
3. **Permissive Wire Traversal:**
   Incoming ACP JSON-RPC frames and `session/update` notifications decode via `std.json.Value` (never `@std.Json(deny_unknown_fields)`), preserving unknown extension fields and logging/ignoring unrecognized update kinds instead of crashing a live turn.
4. **Mandatory 5-Step ACP Upgrade Roadmap & Dropping ACP `fs/*` (`pkg/acp`, R15 P4 / R25 G13):**
   Because `pkg/acp` is shared across Zonda and future ACP agents, upgrades to `pkg/acp` follow a strict 5-step order:
   - **Step A (BLOCKER — FIRST):** Enforce strict **`sessionId` routing** on every incoming `session/update` and permission callback + add a **post-turn notification path** so async background updates arriving after `session/prompt` completes are never dropped or misrouted across concurrent sessions.
   - **Step B:** Add structured `subagents` / native child activity notifications mapped into `ProviderEvent.NativeChildWorkSnapshot`.
   - **Step C:** Support `systemPrompt` / `options` / `additionalDirectories` in `session/new` and `session/load`.
   - **Step D:** Support `session/fork` (backing `ContextCapabilities.supports_native_fork`).
   - **Step E:** Preview ACP v2 capabilities (including narrow `idempotencyKey` support where the remote ACP agent explicitly advertises native prompt deduplication—still paired with our local `prompt_dispatched_at` barrier!).
   - **ACP `fs/*` Explicitly Dropped from Core Scope (R15 P4):** Modern coding agents (Claude Code, Codex, Zed ACP agents) execute file I/O inside their own sandboxes/tools rather than relying on client-hosted `fs/read_text_file` / `fs/write_text_file` callbacks. `pkg/acp` does NOT implement client-side `fs/*` editing callbacks; `ConfinedFs` (§9.5) stays strictly for host file inspection, attachment resolution, and `ResolvedPath` verification.
5. **Prompt-Dispatch Barrier (`BarrierReceipt`) & Strict Post-Dispatch Non-Retry Rule (S6-2, `F-01`, `N-05`, R23 P1):**
   - **Before** writing `session/prompt` bytes to stdin, the turn worker constructs `ClaimedRun.for_attempt(entry, attempt_id)` and commits `WriteReq.RecordPromptDispatched { claimed, now_ms, reply }` under `PRAGMA synchronous = FULL` (§4.4, §4.6), which mints linear `BarrierReceipt` post-COMMIT and passes `move barrier` into infallible `ProviderAdapter.start_turn -> StartTurnOutcome`.
   - **Strict Post-Dispatch Non-Retry Rule:** Once `prompt_dispatched_at IS NOT NULL`, **ONLY** `StartTurnOutcome.NotSent { refused, retryable, code, message }` (explicit refusal before prompt execution) may record `ProviderBatchUnit.RecordPromptRefused` (`attempt.status = 'refused'`) and rewind when `retryable && restart_resend_count < 3` (`N-05`). If the child exits or drops stdio after the first byte crossed (`StartTurnOutcome.OutcomeUnknown { dispatched, .. }`), the runtime **MUST NEVER** retry—it consumes `dispatched` via `hold_unknown_outcome` (reconciling via strong native turn ref if supported, else holding with `status = 'queued', queue_held = 1, hold_reason = OutcomeUnknown` + durable `thread_holds`).
6. **`AcpMcpStdioBridge`:**
   For ACP agents lacking `mcpCapabilities.http`, the adapter attaches an MCP `.Stdio` server pointing to a lightweight stdio-to-orchestrator JSON-RPC relay (`orch-mcp-bridge` / `zondad --mcp-stdio-bridge`) receiving its session credential strictly via **environment variable** (never CLI argv).

### 7.3b Native Claude Code Adapter Blueprint (`AdapterKind.ClaudeCode`, R13 P2)

Direct integration with Claude Code CLI (`--output-format stream-json --input-format stream-json --verbose`) runs as a single-owner actor in `SessionSupervisor`:
- **Protocol & Capabilities:** Parses newline-delimited `stream-json` frames permissively via `std.json.Value`; advertises `NativeRefStrength.Strong` (`session_id` resumable via `--resume`), `supports_steer = true`, `steer_has_delivery_receipt = true` (explicit `still_queued` / injected markers), `context_caps.supports_native_fork = true` (`--resume <id> --fork-session`), and fixed prompt-cache-safe tool lists with `tool_deferred` discovery.
- **Unified Permission Authority (`PreToolUse` Hook + `onFailure: "block"`):** Every tool approval/policy check routes through Zonda's single Policy Engine (§9.1) via Claude's `--permission-prompt-tool` / `PreToolUse` hook configured fail-closed (`onFailure: "block"`), never maintaining a separate divergent Claude-only permission list.
- **Native Subagents:** Maps Claude `Agent` tool lifecycle events into `ProviderEvent.NativeChildWorkSnapshot` governed by `OpenSessionReq.native_child_policy` (§7.4).

### 7.3c Native Codex Adapter Blueprint (`AdapterKind.Codex`, R13 P4)

Direct integration with OpenAI Codex CLI (`codex app-server` over stdio JSON-RPC 2.0) runs as a single-owner actor in `SessionSupervisor`:
- **Protocol & Pinned Schema:** Pins the supported `app-server` JSON-RPC schema version at handshake; uses `expectedTurnId` on steer/interrupt calls to prevent cross-turn race delivery; maps `toolOutput` streams into `ProviderEvent.ToolCallOutputChunk` (`CommandOutputHub`) and approval RPCs into `RuntimeRequestOpened` routed through the unified Policy Engine (§9.1).
- **Capabilities:** Advertises `NativeRefStrength.Strong` (thread resume), `supports_steer = true`, `steer_has_delivery_receipt = true`, native sandbox mode mapped cleanly from `ExecutionModes.runtime_mode` + `CapabilityProfile`, and `NativeChildWorkSnapshot` for Codex `spawn_agent` children.

### 7.4 Native Subagent Governance & Optional Provider Capabilities (DEF-04, R13 P3 / R25)

1. **Native Subagent Governance (`NativeChildPolicy`, R13 P3):**
   Providers with built-in subagents (Claude `Agent`, Codex `spawn_agent`) are governed explicitly by `OpenSessionReq.native_child_policy`:
   - **`Disabled`:** Adapter suppresses/blocks native subagent tools (requiring all delegation through `delegate_task` so Zonda controls budgets, isolation, and approvals).
   - **`ObserveOnly` (default for interactive roots):** Adapter allows native subagents within provider limits and streams `ProviderEvent.NativeChildWorkSnapshot` into `native_child_runs` + `process_bound` `thread_holds ('native:<attempt_id>')` (fixing DEF-04 so `work_state` stays `WaitingForChildren` while native children run, and startup crash recovery clears dead `process_bound` holds cleanly).
   - **`Bounded { max_children }`:** Enforces an explicit concurrency cap on native subagents via the `PreToolUse` / approval hook.
   - **Root-Tree Cost Non-Double-Counting Invariant:** When a provider reports aggregate session tokens/cost that already include its native subagents, `native_child_runs` records informational metrics only and **never** adds a second charge to `budget_scopes` (only orchestrator-spawned `delegated_tasks` with distinct sessions charge their own child `budget_scopes` rolling up to the root).
2. **Steer Delivery Receipts != RPC Ack:** Only when `caps.steer_has_delivery_receipt == true` and `ProviderEvent.SteerDelivered` arrives does `turn_items` mark `SteerApplied`; otherwise, if the turn completes without delivery, finalization marks `SteerDeclined` and requeues the steer message via `steer_queue_position`.
3. **Prepared Compaction Cut-Point Validation:** Before `apply_prepared_compaction` commits, the adapter validates that `CompactionCutPoint` aligns with a safe provider message boundary (never slicing between a `ToolCall` and its `ToolResult`).
4. **Usage-Limit Hints:** `ProviderEvent.UsageLimitHint { resume_at_ms }` terminates the limited run cleanly and arms a linked continuation run via `DueHintScheduler` (capped at `MAX_USAGE_LIMIT_CHAINS = 5`, §8.2).
5. **Fail-Closed Elicitation:** If an adapter emits an `Elicitation` schema request when `caps.supports_elicitation == false` or outside an authorized interactive session, the adapter responds immediately with a structured decline rather than hanging the turn.

### 7.5 Multi-Host Federation Seam (`RemoteHostPort`, `PeerSupervisor` & Invariant I-13, R21)

To support remote workstations, Linux build boxes, and companion devices without ever turning SQLite into a distributed multi-master database (Anti-Pattern `R-05`), `orch.runtime` exposes a narrow **`RemoteHostPort`** seam enforcing **Invariant I-13 ("One Home Per Thread")**:

```blood
namespace orch.runtime

@derive(Eq, Show)
pub enum RemoteError {
    Unreachable { environment_id: EnvironmentId, message: str },
    IdentityConflict { environment_id: EnvironmentId, expected_pubkey: str, got_pubkey: str },
    Refused { code: str, message: str },
    /// Network dropped AFTER launch bytes crossed transport; peer receipt lookup required!
    LaunchOutcomeUnknown { launch_id: str, message: str },
    Unauthorized { message: str },
}

@derive(Eq, Show, std.Json)
pub struct RemotePeerHello {
    pub environment_id: EnvironmentId,
    pub pubkey_hex: str,
    pub current_cursor: StreamCursor,
    pub capabilities_json: str,
}

@derive(Eq, Show, std.Json)
pub struct RemoteLaunchReceipt {
    pub launch_id: str,
    pub remote_thread_id: ThreadId,
    pub remote_run_id: RunId,
    pub accepted_at_cursor: StreamCursor,
}

@derive(Eq, Show, std.Json)
pub struct RemoteObservation {
    pub remote_thread_id: ThreadId,
    pub work_state: WorkState,
    pub observed_cursor: StreamCursor,
    pub pending_question_json: Option<str>,
    pub terminal_outcome_json: Option<str>,
}

/// Narrow federation port wired by `orch.remote` (SSH-first in M6, companion in M7, relay in M8).
pub shareable service RemoteHostPort {
    fn hello(env_id: EnvironmentId) -> RemotePeerHello fails { RemoteError }
    fn launch_child(env_id: EnvironmentId, launch_id: str, spec_json: str) -> RemoteLaunchReceipt fails { RemoteError }
    /// Idempotent lookup by `launch_id` when a prior `launch_child` failed with `LaunchOutcomeUnknown`.
    fn lookup_launch(env_id: EnvironmentId, launch_id: str) -> Option<RemoteLaunchReceipt> fails { RemoteError }
    fn observe_child(env_id: EnvironmentId, remote_thread_id: ThreadId, after: Option<StreamCursor>) -> RemoteObservation fails { RemoteError }
    fn stop_child(env_id: EnvironmentId, remote_thread_id: ThreadId, stop_generation: i64) -> () fails { RemoteError }
}
```

- **Pinned Peer Identity & Backup-Restore Protection (R21 P1/P2):** `environment_links` pins each remote daemon's Ed25519 `pinned_pubkey_hex` (TOFU on pairing or explicit SSH host key); any mismatch flips `environment_links.state = 'identity_conflict'` and fails closed. Every `launch_child` and `observe_child` exchanges `(log_run_id, sequence)` cursors so if a remote peer restores from backup, the parent detects `log_run_diverged` immediately.
- **Zero Blind Resend & Owed Stops (`remote_children`, R21 P3):**
  1. `DelegateTask` with `target_environment = Some(env_id)` records `remote_children (launch_state = 'intent', launch_id = <deterministic>, needs_work = 1)` and enqueues `EffectKind.DelegatedTaskLaunch` (`Control`/`Other`, `REPLAY_SAFE`).
  2. Before transmitting, `DelegatedTaskLaunch` records `sent_peer_log_run` / `sent_peer_sequence` (`launch_state = 'sent'`). If transport fails mid-flight (`LaunchOutcomeUnknown`), retries call **`lookup_launch(env_id, launch_id)`** FIRST—never blindly re-launching a duplicate remote task!
  3. **Owed Stops Outlive Parent Deletion:** `remote_children` has **no FK to `delegated_tasks` or `threads`**. Cancelling or deleting a parent increments `stop_generation` (`needs_work = 1`); `PeerSupervisor` retries `stop_child` on reconnect until `stop_confirmed_gen == stop_generation`.
  4. **Pull-Only Observation & Authority Meet:** Remote children run strictly on the remote home daemon; the parent pulls bounded `RemoteObservation` snapshots (never replicating full remote `turn_items` into the local DB). Effective authority on the remote host is the **meet (intersection)** of `environment_links.mode_ceiling`, remote project policy, and caller ceiling; remote `Approval` / `SecretRequest` items require human approval (`HumanAuthority` + zero-DB secret deposit, §9.3).
- **Transport Phasing:** M6 ships **SSH-first (`ssh -W` / Unix-socket forwarding)** with zero open TCP ports; M7 ships **Companion Device Pairing** (`client_devices`, scoped tokens, mobile attention inbox); M8 adds optional **Audited E2E Relay** (relay never sees plaintext prompts or secrets).

---

## 8. Crash Recovery, Restart Continuation, Checkpointing, Context Engineering & Extension Architecture

### 8.1 Ordered Startup Gate & Complete Run-Recovery State Matrix (DEF-01, DEF-04, DEF-09, DEF-10, DEF-11, DEF-16)

No external RPC/UI traffic or outbox worker lane starts until the **Ordered Startup Gate** completes synchronously in this exact sequence (`ProviderRuntimeRecoveryService.ts:568-605, 760, 830, 1431-1444`):

1. **Open `bsqlite` + Verify Migrations + `min_reader_version` + `event_log_runs` + `automation_paused`:**
   - Open via `Database.open_writer_with_key(path, scratch, sip_key)` (`PRAGMA synchronous = FULL`, `PRAGMA foreign_keys = ON`, `PRAGMA wal_autocheckpoint = 0`, `PRAGMA cache_size = -4096`).
   - Verify `binary_version >= orch_meta.min_reader_version` (fail closed on unsupported downgrades, §4.6).
   - Inside `db.transaction_immediate`: read `last_clean_shutdown_at` (`was_clean_shutdown: bool`), read `automation_paused` (I-14: if `1`, startup still runs full state recovery and allows interactive human commands, while keeping unattended scheduled/heartbeat/remote launches paused until human clears it!), clear `last_clean_shutdown_at = NULL`, and **append a brand-new `event_log_runs` row** with a fresh random `log_run_id` and `started_after = head` (DEF-10 / R21).
2. **Step 1a — `reconcileAfterProcessLoss(now_ms)` (MUST RUN FIRST):**
   - Cancel **both `pending` AND `running`** rows of the **7** `PROCESS_BOUND` effect kinds (`status IN ('pending', 'running') → 'cancelled', completed_at = now_ms, last_error = 'process_loss'`).
   - Inspect all `running` rows of the **17** `REPLAY_SAFE` effect kinds (plus `Unknown`):
     - If `attempt_count >= max_attempts` → transition to **`status = 'failed', failure_class = 'crash_loop', completed_at = now_ms`** and execute that kind's atomic terminal settlement (§5.4; DEF-16).
     - Otherwise → requeue (`status = 'pending', claimed_at = NULL, claim_token = NULL, available_at = now_ms`, preserving `attempt_count`).
   - **Runtime Request Triage & Recorded-Answer Recovery (DEF-09 / R20 P2):**
     - `Approval`, `Elicitation`, and `SecretRequest` rows in `status = 'pending'` → `status = 'expired', response_mode = 'not_resumable'` (ephemeral handles are gone).
     - `UserQuestion` rows in `status = 'pending'` → **remain `status = 'pending'` with `response_mode = 'message'`** so the user's answer survives restart as next-turn input.
     - **Answered-but-Undelivered Recovery (DEF-09, `N-07`):** Any row with `status = 'answered' AND answer_delivery = 'recorded'` (meaning the decision committed durably just before a crash cancelled the `PROCESS_BOUND` `RuntimeRequestRespond` effect!) is settled in **one atomic TX**: keeping `status = 'answered'` and `answer_json` intact, set `answer_delivery = 'undeliverable'`; for `UserQuestion`, enqueue the recorded answer as the thread's next queued `Message` (no Rank-1 card — nothing left for the human to do); for `Approval`, `Elicitation`, and `SecretRequest`, open a Rank-1 `attention_items` card (`BlockReason.AnswerUndelivered`).
   - **Clear Ephemeral `process_bound` Holds & Stale Native Children (DEF-04, `F-07`):** Delete all `thread_holds` where `hold_class = 'process_bound'` (`native:<attempt_id>`) and mark any `native_child_runs` with `state IN ('running', 'requires_action')` as `state = 'cancelled'`.
   - **Invalidate Prior-Boot Compactions & Guard Uncertain Transfers (DEF-11 / I-15):** Mark any `compaction_jobs` with `state IN ('preparing', 'ready', 'applying') AND boot_id <> current_boot_id` as `'invalidated'`. Mark any `context_transfers` with `status = 'delivering'` as **`status = 'uncertain'`** so recovery NEVER blindly resends the transfer into the same native session!
   - **Sweep Orphan Workspace Locks (DEF-14):** Reconcile any `orch:` worktree lock tokens on disk that have no matching `isolation_workspaces` or live `obligations` row.
3. **Step 1b — Upgrade Stranded `mode: "wait"` Tasks & Re-Evaluate Join Groups (P1-17):**
   - Upgrade every undelivered `delegated_tasks` row with `completion_wake = 'settled_only' AND completion_delivery = 'pending'` to `completion_wake = 'always'`.
   - Re-evaluate all `spawn_groups (status = 'open')` for expired deadlines or already-satisfied/unsatisfiable counts, and trigger cohort delivery for any ready parent cohorts.
4. **Step 2 — Complete Active-Attempt Recovery Matrix (B1, DEF-01: Zero Double-Send, Earlier-Attempt Guard, `thread_holds` & Dedupe):**
   For every non-terminal active run (`status IN ('starting', 'running')`), inside the **same atomic transaction**:
   - **Pre-Step (MANDATORY, B1):** Cancel **all** unsettled (`pending` + `running`) `Turns` effects belonging to `run_id` (`last_error = 'recovery_superseded'`).
   - **Attempt Classification Rule (B1, `N-05`):** Inspect `runs.active_attempt_id` **AND** check whether **any earlier non-refused attempt** (`status <> 'refused'`) of `run_id` has `prompt_dispatched_at IS NOT NULL`:
     - If `active_attempt` has `prompt_dispatched_at IS NULL` (or is `None`), AND any earlier attempt of `run_id` with `status <> 'refused'` had `prompt_accepted == 1` → classify under **Row 4** (NEVER Row 2!).
     - If `active_attempt` has `prompt_dispatched_at IS NULL` (or is `None`), AND any earlier attempt of `run_id` with `status <> 'refused'` had `prompt_dispatched_at IS NOT NULL && prompt_accepted == 0` → classify under **Row 3** (NEVER Row 2!).
     - Only when **NO** non-refused attempt (`status <> 'refused'`) of `run_id` ever committed `prompt_dispatched_at IS NOT NULL` may **Row 2** run! *(Attempts explicitly marked `status = 'refused'` via `RecordPromptRefused` are excluded so a retryable refusal followed by a crash rewinds cleanly via Row 2 instead of falsely holding under Row 3.)*

   | Row | Run `status` | Effective Attempt State (`active_attempt` + earlier non-refused attempt check) | Recovery Action (Atomic TX, after cancelling unsettled `Turns` effects of `run_id`) |
   |---|---|---|---|
   | 1 | `Starting` or `Running` | `interrupt_requested == 1` (any attempt state) | Finalize run `Interrupted`, abandon partial attempt, emit `InterruptResult`, wake parent cohort if subagent. (Never resend a stopped run!) |
   | 2 | `Starting` or `Running` | Active attempt is `None` OR `prompt_dispatched_at IS NULL`, **AND NO earlier non-refused attempt (`status <> 'refused'`) of `run_id` has `prompt_dispatched_at IS NOT NULL`** *(never executed by provider)* | If `user_authored && !was_clean_shutdown && !has_unclaimed_shutdown_resend`: hold for user review (`status = 'queued', queue_held = 1, hold_reason = 'crash_review'`, insert durable `thread_holds ('held_run:' + run_id)` + open Rank-1 `attention_items` card; DEF-01). Otherwise if `restart_resend_count < MAX_RESENDS` (`3`): clear `has_unclaimed_shutdown_resend = 0`, increment `restart_resend_count`, rewind `status = 'starting', started_at = NULL, active_attempt_id = NULL`, abandon partial attempt, enqueue `ProviderTurnRestart` (`Turns`, `dedupe_key = "restart:" + run_id`). If `restart_resend_count >= 3`: finalize `Failed("max_resends_exceeded")`. |
   | 3 | `Starting` or `Running` | Active attempt (or latest dispatched non-refused earlier attempt, `status <> 'refused'`) has `prompt_dispatched_at IS NOT NULL` AND `prompt_accepted == 0` *(outcome unknown!)* | **Never blindly resend.** If provider exposes a strong `native_turn_ref` that reconciles the turn, adopt/continue; otherwise hold for explicit human review (`status = 'queued', queue_held = 1, hold_reason = 'outcome_unknown'`, insert durable **`thread_holds ('held_run:' + run_id)`** so `work_state` stays `Working` even on delegated children [DEF-01!], open Rank-1 `attention_items` card, abandon partial attempt, emit `OutcomeUnknownHeldNotice`, zero `Turns` effect enqueued). |
   | 4 | `Starting` or `Running` | Active attempt (or earlier attempt) has `prompt_accepted == 1` *(covers BOTH `Running` AND a `Starting` run that crashed twice!)* | Increment `process_loss_count += 1` iff `!was_clean_shutdown`. Resumable iff ALL hold: (1) `thread.native_ref_strength == Strong` & `native_thread_ref.is_some()`, (2) `!thread.stop_requested`, (3) `process_loss_count <= MAX_CONTINUATION_CHAIN` (`3`). If resumable: set `status = 'starting'` (prior attempt marked `abandoned`), enqueue `ProviderRuntimeContinue` (`Turns`, `dedupe_key = "continue:" + run_id`). Else: finalize `Failed("process_loss_unresumable" \| "continuation_budget_exceeded")`, settle lost tool calls via CAS, wake parent cohort. |

   - **Execution-Time Guard (B1):** When a `Turns` worker executes `ProviderTurnStart`, `ProviderTurnRestart`, or `ProviderRuntimeContinue`, it verifies inside its attempt-allocation/dispatch TX that `run.status == Starting && run.queue_held == 0 && (entry.attempt_id matches run.active_attempt_id)`; otherwise it settles as a stale no-op without contacting the provider.
5. **Step 3 — Re-Arm Usage-Limit Timers & Mandatory Two-Way Post-Recovery Assertion (B1):**
   - Do **not** resume any thread whose `threads.usage_limit_resume_at > now_ms`—seed `DueHintScheduler` while keeping `work_state = Working` (B6).
   - Rebuild `effect_runnable_heads` and `threads.work_state` across recovered threads.
   - **Mandatory Post-Recovery Assertion (before opening lanes, B1):**
     1. Assert `0` runs remain in `status = 'running'`.
     2. For **every** run with `status = 'starting'`, assert **exactly `1`** unsettled effect in `{'provider_turn_start', 'provider_turn_restart', 'provider_runtime_continue'}` exists for that `run_id`.
     3. For **every** run with `status != 'starting'` (including `queued` with `queue_held = 1` and all terminal statuses), assert **exactly `0`** unsettled effects in `{'provider_turn_start', 'provider_turn_restart', 'provider_runtime_continue'}` exist for that `run_id`.
     4. Assert `0` `process_bound` `thread_holds` remain from prior boots and `0` `context_transfers` remain in `status = 'delivering'`.
     Fail startup loudly if any assertion fails.
6. **Step 4 — Seed `DueHintScheduler` (All 8 Due Sources, 30 s Cap) & Start Scopes 0–3:**
   Query `NextDueTimestamp` across all 8 durable due sources (§5.7), start `DueHintScheduler`, start the 4 outbox worker lanes (respecting `automation_paused`), and open external RPC/MCP intake.

### 8.2 Usage-Limit Auto-Resume (End Run + Linked Continuation + Chain & Budget Caps, B6, DEF-21)

Matching T3 (`ProviderRuntimeRecoveryService.ts:767+`) and hardened with mandatory bounds (I-14 / R25 C4):
- **Chain Cap:** `MAX_USAGE_LIMIT_CHAINS = 5` per thread (tracked via `threads.usage_limit_chain_count`, reset on human `SubmitMessage`). Once reached, the thread transitions to `Failed("usage_limit_chains_exhausted")` and opens an `attention_items` card instead of looping forever across repeated rate limits.
- **On `ProviderEvent.UsageLimitHint { resume_at_ms }`:** Under thread lock (`ProviderBatchUnit.RecordUsageLimitHint`), end the limited run cleanly (`status = 'interrupted', stop_reason = 'usage_limited'`), increment `usage_limit_chain_count`, persist `threads.usage_limit_resume_at = resume_at_ms` and `threads.usage_limit_source_run_id = run_id`, keep `threads.work_state = WorkState.Working` (B6), and notify `DueHintScheduler`.
- **On Due Dispatch (`now_ms >= resume_at_ms`):** Acquire thread lock and send `WriteReq.DispatchDueUsageLimit`: verify `thread.status == Active && !thread.stop_requested && !automation_paused && thread.usage_limit_resume_at <= now_ms` **AND verify `BudgetScope` headroom (`state IN ('open', 'wrap_up')`)** (R25 C4!). Atomically clear `usage_limit_resume_at = NULL` and enqueue a linked continuation run (`status = 'queued', queue_held = 0, queue_lane = Notification, created_at_stop_epoch = thread.stop_epoch, created_at_stop_seq = S, usage_limit_continuation_of_run_id = source_run_id`). If budget is exhausted, fail cleanly with `BudgetExhausted` instead of spawning an unbudgeted continuation.
- **On Restart While Parked:** Step 3 sees `usage_limit_resume_at > now_ms`, keeps `work_state = Working`, skips immediate resumption, and re-arms `DueHintScheduler` (and §5.7's scoped clock-setback clamp NEVER collapses `usage_limit_resume_at` to 30 s!).

### 8.3 Pluggable `CheckpointProvider`, Overlap-Aware Restore & Conflict Preflight (DEF-13 / R07, R10, R18)

```blood
namespace orch.runtime

@derive(Eq, Show)
pub enum CheckpointError {
    UnknownProvider { kind: str },
    NotIsolated { workspace_root: str, reason: str },
    OverlapConflict { overlapped_run_ids: Vec<RunId>, conflict_paths: Vec<str> },
    CaptureFailed { message: str },
    BaselineDeadlineExceeded { elapsed_ms: u64 },
    RestoreValidationFailed { checkpoint_id: CheckpointId, reason: str },
    RestoreFailed { message: str },
    PinFailed { checkpoint_id: CheckpointId, message: str },
}

@derive(Eq, Show, std.Json)
pub struct CheckpointScope {
    pub project_id: ProjectId,
    pub workspace_root: str,
    pub thread_id: ThreadId,
    pub run_id: RunId,
}

// Note (`F-04`): `CheckpointRef` is declared in `namespace orch.core` (§3.2) so `orch.store`
// (`EffectSettlement.CheckpointCaptured`) never depends upward on `orch.runtime`.

@derive(Eq, Show, std.Json)
@std.Json(tag: "verdict", rename_all: "snake_case")
pub enum UndoVerdict {
    Clean,
    PerFileCasEligible { safe_paths: Vec<str>, skipped_conflict_paths: Vec<str> },
    UnsafeOverlap { overlapped_run_ids: Vec<RunId>, reason: str },
}

@derive(Eq, Show, std.Json)
pub struct ConflictPreflight {
    pub clean: bool,
    pub conflicting_paths: Vec<str>,
    pub merged_tree_oid: Option<str>,
}

pub shareable service CheckpointProvider {
    fn supports(kind: CheckpointProviderKind) -> bool
    /// Phase 1 (pre-turn baseline): fast capture (`<= 5 s` deadline) using private `GIT_INDEX_FILE`.
    fn capture_baseline(scope: CheckpointScope) -> CheckpointRef fails { CheckpointError }
    /// Phase 2 (post-turn capture): runs off-lock on `Housekeeping` lane after run ends.
    fn capture_post_turn(scope: CheckpointScope, baseline: CheckpointRef) -> Option<CheckpointRef> fails { CheckpointError }
    /// Overlap & per-file CAS safety preflight before mutating files (DEF-13).
    fn plan_restore(target: CheckpointRef, overlapped_run_ids: Vec<RunId>, per_file_cas: bool) -> UndoVerdict fails { CheckpointError }
    /// All-or-none restore across one or more scopes (respecting per-file CAS when requested).
    fn restore_all(targets: Vec<CheckpointRef>, per_file_cas: bool) -> () fails { CheckpointError }
    /// Zero-worktree 3-way conflict preflight (`git merge-tree --write-tree` or Zonda snapshot compare; R18 P3).
    fn compare(base_ref: str, branch_a: str, branch_b: str) -> ConflictPreflight fails { CheckpointError }
    /// Pin/unpin so provider retention pruning never evicts active baselines.
    fn set_pinned(target: CheckpointRef, pinned: bool) -> () fails { CheckpointError }
}
```

**Core Checkpointing & Overlap-Safety Invariants (DEF-13 / R07/R10/R18):**
1. **Two-Phase Capture & Span Recording:** Every `checkpoints` row records `span_start_seq` (captured at baseline), `span_end_seq` (captured at post-turn), `shared` (1 if any other thread targeted the same `workspace_root` during `[span_start_seq, span_end_seq]`), `head_oid`, `branch_name`, and **`overlapped_run_ids_json`** (every other run—active OR already finished!—that modified the same mutable `workspace_root` during that sequence span).
2. **Overlap-Aware Restore (`isCheckpointRestoreIsolated`, DEF-13):**
   Before `RollbackThread { restore_files: true }`:
   - **Stop thread's own live run first** (never restore files under a running turn).
   - Check **BOTH** currently active threads on `workspace_root` **AND** `checkpoints.overlapped_run_ids_json` (fixing DEF-13 where V2 previously ignored an already-finished sibling whose edits overlapped `[span_start_seq, span_end_seq]` and silently wiped its work!).
   - If overlap exists and `per_file_cas == false` → fail closed with `CheckpointError.OverlapConflict` (`UndoVerdict.UnsafeOverlap`).
   - If `per_file_cas == true` → `plan_restore` compares each modified file's current workspace SHA-256 against the target run's post-turn SHA-256 and restores **only** files unchanged since that run, returning `skipped_conflict_paths` untouched!
   - Chat-only rollback (`restore_files == false`) remains always allowed and bypasses `CheckpointCapture` (§5.3 Bypass 2).
3. **Built-In Git Refs Implementation (`orch.extensions`, R18 P4):**
   - Stores hidden refs under `refs/orch/checkpoints/<thread_id>/<checkpoint_id>` (zero impact on user branches or `git status`).
   - Runs every Git capture using a **private temporary `GIT_INDEX_FILE`** with **`-c core.ignorestat=false -c core.splitIndex=false`** so captures NEVER touch or corrupt the user's `.git/index` or race interactive `git add`!
   - Enforces a **`5 s` baseline deadline** (degrading cleanly with a warning event rather than hanging a turn start on giant untracked build directories).
   - Implements `compare` via pure-Blood `std.sys.Process` invoking `git merge-tree --write-tree --merge-base=<base> <a> <b>` (zero worktree checkout needed for `orch.landing` conflict preflight!).

### 8.4 Unified Context Transfers (`context_transfers`), Fork/Merge-Back, 3-Tier Cache-Aware Compaction & `HandoffPackV1` (DEF-11, DEF-12, I-15, R22)

1. **Unified Crash-Safe `context_transfers` Ledger (Fixes DEF-11 / I-15):**
   Replaces V2's `context_handoffs` for ALL 5 transfer kinds (`fork | provider_handoff | merge_back | subagent_spawn | import`):
   - **Phase 1 (Reserve):** Commit `context_transfers (status = 'pending')` with `pack_artifact_id` pinned via `artifact_pins(holder_kind = 'transfer')`.
   - **Phase 2 (Guard & Deliver):** Before sending to a provider session, `WriteReq.BeginTransferDelivery` executes the SQL guard:
     ```sql
     UPDATE context_transfers
     SET status = 'delivering', delivery_attempt_id = ?1, delivery_native_ref = ?2, updated_at = ?3
     WHERE transfer_id = ?4
       AND (status = 'pending' OR (status = 'uncertain' AND delivery_native_ref <> ?2))
     RETURNING transfer_id;
     ```
     - On `PromptAccepted` → atomically marks `status = 'consumed', consuming_run_id = run_id`.
     - On crash or `OutcomeUnknown` while `status = 'delivering'` → transitions to **`status = 'uncertain'`** (NEVER blindly resending to the same `delivery_native_ref`!). Recovery MUST either reconcile via strong native ref OR open a **brand-new** native session (with a new `delivery_native_ref`) before re-delivering!
2. **Immutable Fork Lineage (`thread_history_members`), Two-Step Paging & `MergeBack` (Fixes DEF-12 / I-15 / R22 §3.3):**
   - `Command.ForkThread { source_thread_id, new_thread_id, point: Head | AtRun | AtItem, files: SharedWorkspace | NewWorktree | ReflinkClone, target_model }`:
     - Copies ordered ancestor run memberships into `thread_history_members (thread_id, position, run_id, max_item_ordinal)` inside one TX (replacing unindexed `fork_run_ids_json`).
     - If same provider + `context_caps.supports_native_fork`, attempts `ProviderAdapter.fork_session` (`strategy = 'native_fork'`); otherwise pins a `HandoffPackV1` transfer (`strategy = 'full_pack'`).
     - Parent compaction (`compacted_through_run_id`) and parent deletion (`PurgeDeletedThread`, §4.5) **never** delete any `runs` row still referenced in `thread_history_members` by an existing fork!
   - `StoreReadReq.ThreadHistoryPage` uses two-step indexed reads (`<= 8` runs from `thread_history_members` by PK, then `turn_items` by `idx_turn_items_run_ordinal` clamped at `max_item_ordinal`), achieving `< 0.1 ms` latency in `bsqlite` (vs 23 ms full join sort; R22).
   - `Command.MergeBack { fork_thread_id, note }`: builds a deterministic `HandoffPackV1` (summary + touched files + pinned artifact refs + delta since fork point) and records one `context_transfers (kind = 'merge_back')` onto the parent thread (enforcing at most 1 open merge-back per target via `ux_transfers_merge_back_open`), injecting it on the parent's next turn.
3. **3-Tier Cache-Aware Compaction (`compaction_jobs` + `thread_context_state` + `PrefixParts`, R22 P4/P5):**
   To avoid needlessly destroying warm provider prompt caches (which cost 5–10x on cache miss!), compaction operates in **3 tiers** tracked in `thread_context_state` (`used_tokens`, `window_tokens`, `cache_ttl_ms`, `cache_expires_at`, `prefix_hash`):
   - **Static `PrefixParts` Discipline:** Prompt assembly keeps `[system_prompt, sorted_fixed_tool_schemas, promoted_project_artifacts]` byte-identical across turns (`prefix_hash`) so prefix caches stay warm.
   - **Tier 1 — Background Prepare (`used_tokens / window_tokens >= 75%`):** Inserts `compaction_jobs (tier = 'background', state = 'preparing', context_epoch, boot_id)` and summarizes off-lock into `state = 'ready'` **without touching the live session or busting the prompt cache**.
   - **Tier 2 — Free Idle Apply (`now_ms >= cache_expires_at` while thread is idle & Tier 1 is `ready`):** Applies the prepared compaction (`ApplyCompaction`) right *after* the provider's prompt cache has already naturally expired—reclaiming context with **zero cache-busting penalty**!
   - **Tier 3 — Hard / Manual Apply (`used_tokens / window_tokens >= 90%`, or `provider_compacts_at` reached, or human `CompactThread`):** Immediately reserves/prepares and applies compaction before the next turn.
   - **Strict Shrink Guard (`ck_comp_smaller`):** `ApplyCompaction` commits ONLY when `context_epoch` matches AND `tokens_after < tokens_before` (if summarization failed to shrink context, marks `compaction_jobs.state = 'failed'` and falls back to bounded truncation/spill rather than looping). Prior-boot in-flight jobs are invalidated at startup (§8.1).
4. **Zero-LLM `HandoffPackV1` (R22 P2):**
   Every provider handoff, non-native fork, subagent spawn brief, and `MergeBack` produces a **deterministic, zero-LLM `HandoffPackV1`** assembled directly from durable projections (`goal`, `current_state`, `decisions`, `touched_files`, `open_checks`, `pinned_artifact_refs`, `last_n_turns_digest`), strictly capped at `<= 6,000` tokens (overflow spilled to a pinned `artifact_versions` row)—eliminating handoff latency, summary hallucinations, and hidden LLM costs.

### 8.5 Extension Contract Seam (Invariant I-16), `ExtensionHost` & Reducer Workflows (DEF-17, R03/R04/R14/R16)

Resolving the V2 §2.1 vs §8.5 contradiction (DEF-17), **core (`orch.store`) is the SOLE writer of `orch.db`**. Extensions NEVER open RW connections to `orch.db` or piggyback custom tables onto core migrations. Instead, every first-class and third-party extension builds strictly on the **I-16 Extension Contract Seam**:

1. **Extension State & Command Protocol (I-16):**
   - **Own Persistence:** Stateful extensions (`orch.schedule`, `orch.workgraph`, `orch.landing`, etc.) own their own isolated `bsqlite` database file (e.g., `ext_schedule.db`, `ext_workgraph.db`) with their own migrations.
   - **Event Consumption:** Extensions poll or subscribe to the versioned **Core Event Catalogue (§3.4)** via `StoreReadReq.EventsSince` using a durable `(log_run_id, sequence)` cursor stored in their own DB (resyncing cleanly on `log_run_diverged` or `pruned`).
   - **Intent-First Idempotent Core Commands:** Before calling any core `Command`, an extension commits its own local intent row + deterministic `command_id = stable_command_id(ext_name, local_id, attempt_key)` in its own DB, then dispatches the core command (`Principal.Extension { extension_id }`). Crashing between local commit and core command send replays idempotently via `command_receipts`!
   - **Core Primitives Available to Extensions:** Extensions coordinate cleanly through `ManageThreadHold` (`thread_holds` keeping `work_state = Working`), `due_timers` (firing `timer.fired` via `DueHintScheduler`), `artifacts` (typed blackboard), `DeliverSignal` (System/Human-authorized), and registered `EffectKind.Ext { name }` rows.
2. **`ExtensionHost`: Launch Patches, Deny-Only Policy Hooks & Durable Observers (R04 P4, R08):**
   - **Additive `LaunchPatch`:** On session/turn open, extensions may contribute additive hints (extra system context, skills, env vars matching allow-list) tagged per extension with `OnPatchError = FailClosed | SkipContribution`. Extensions CANNOT raise `RuntimeMode`, `InteractionMode`, `CapabilityProfile`, or `BudgetLimits`.
   - **Deny-Only Policy Hooks (Rejecting Paseo Anti-Pattern `R-08`):** Extensions may register pre-execution policy hooks returning `Deny { reason } | Abstain` ONLY—an extension hook can **NEVER return `Allow` or auto-approve a human request**!
   - **Durable Event Observers & Causation Depth Limit:** Observer callbacks run off the core `StoreWriter` thread from durable cursors and carry `causation_depth: u32` (`F-17`, matching `AuthContext.causation_depth`; hard-capped at **`MAX_CAUSATION_DEPTH = 3`** so two extensions can never trigger an infinite event ping-pong loop!).
   - **3 Trust Tiers:** `T0` (in-process compiled Blood extension packages like `orch.schedule`/`orch.workgraph`), `T1` (sandboxed Lua/Wasm script hooks with strict memory/instruction budgets), `T2` (out-of-process stdio JSON-RPC plugins with zero direct DB/filesystem credentials).
3. **Reducer Workflows (`WorkflowDef`, Fixes DEF-17 / R16 P2):**
   Durable multi-step workflows live in `orch.extensions` (`ext_workflows.db`, never `orch.db`) as **explicit state-machine reducers** (explicitly rejecting Temporal-style history-replay determinism — Anti-Pattern `R-06`, `N-08`):
   - **Version-Pinned Instances:** Every workflow row stores `(workflow_id, definition_id, definition_version, row_version, status, state_json)`. Running instances execute against their pinned `definition_version` until terminal; upgrading a workflow definition never corrupts mid-flight instances.
   - **Prompt-Aware Activity Cache Key (Fixes DEF-17 / R14):** Activity memoization keys hash **`sha256(workflow_id | step_id | ordinal | definition_version | canonical_input_json | prompt_hash)`**—so editing a workflow step's prompt or inputs deterministically invalidates stale cached results instead of silently replaying outdated outputs!
   - **Optimistic CAS:** Transitions execute `UPDATE workflows SET status = ?1, row_version = row_version + 1, state_json = ?2 WHERE workflow_id = ?3 AND row_version = ?4 RETURNING row_version`.

### 8.6 First-Class Extension Packages Architecture & Reserved Live-Handoff Seam (I-16, R01–R19, `F-17`)

Eight first-class extension packages ship cleanly atop the I-16 seam (grouped into 7 rows below)—keeping `orch.core` / `orch.store` lean while giving Zonda best-in-class market capabilities:

| Extension Package | Own DB / State | Core Seams Used | Key Contracts & Invariants |
|---|---|---|---|
| **`orch.schedule`** *(Schedules, Heartbeats & Event Triggers; R03, R19)* | `ext_schedule.db` (`schedules`, `schedule_runs`, `trigger_dedupe`) | `due_timers`, `EventsSince`, `Command.SubmitMessage`/`CreateThread`, `automation_paused` | Supports `once`, `schedule.CronSchedule` with `ZoneOffsets` port, `heartbeat` (interval + `HEARTBEAT_OK` silent suppression), and webhook/FS/git event triggers. Atomic claim (`WHERE next_fire_at <= ? AND claim_token IS NULL`), explicit `MisfirePolicy = FireOnceLatest \| Skip \| CatchUp(max)`, `OverlapPolicy = Skip \| Queue \| CancelPrevious`, mandatory per-schedule `BudgetScope`, **never clears human `stop_requested`** (DEF-08), respects global `automation_paused` (I-14). |
| **`orch.workgraph`** *(Task DAGs & Living Spec Contracts; R01, R09, R12, R17)* | `ext_workgraph.db` (`specs`, `work_nodes`, `work_edges`, `acceptance_runs`) | `EventsSince`, `spawn_groups`, `Command.DelegateTask`, `artifacts`, `check_receipts` | Strict **contract vs narrative split** (machine-checkable acceptance criteria + `check_receipts` vs prose notes); pure readiness classifier (`Blocked \| Ready \| Running \| Accepted \| Failed \| Unreachable`); automatic **`Unreachable` propagation** when an upstream dependency permanently fails; propulsion loop lives in deterministic Blood code (zero LLM polling!); `proposed` backlog human gate before auto-dispatch; fenced acceptance requiring `ObservedByRuntime` check receipts matching current tree OID. |
| **`orch.candidates` & `orch.panels`** *(Best-of-N Tournaments, Bounded Advisor & Committee; R04, R06, R17)* | `ext_candidates.db` | `spawn_groups` (`All`/`Quorum` + deadline), `IsolationKind.GitWorktree`, `HostCheckRun`, `artifacts`, `decision_gates` | **Best-of-N Candidates:** spawns `N` isolated candidates under a carved `BudgetScope`, runs deterministic `HostCheckRun` gates first, optionally invokes a **blinded judge** (stripped of provider/model labels, reading only diff + verified check receipts), and opens a human `decision_gates` pick before landing. **Bounded Advisor / Panel:** spawns 1 advisor or 2–3 reviewer panelists in read-only `Plan` mode with strict 1-round / `<= 2`-round cap, structured `submit_output` synthesis, zero write authority. |
| **`orch.teams`** *(Peer Team Boards & Lateral Mailboxes; R12, R13, R17)* | `ext_teams.db` (`teams`, `team_members`, `board_messages`, `pair_counters`) | `artifacts` (`root` scope), `EventsSince`, `Command.MessageTask`, `budget_scopes` | Enables peer-to-peer collaboration **without breaking tree authority**: lateral communication intersects authority (`min(sender, receiver)` — can NEVER escalate privileges!), enforces hard **`MAX_LATERAL_HOPS = 3`** and per-pair exchange cap (`<= 6`), tags peer messages with **`taint`** (`UntrustedText` + `ClaimedByAgent`), follows the **1-lock rule** (§5.2), and detects stalls via deterministic SQL queries over `threads`/`runs` (zero LLM patrol supervisor — Anti-Pattern `R-01`!). |
| **`orch.landing`** *(Scope Claims, Conflict Preflight, Resumable Landing Queue & Semantic Rebase; R02, R05, R18)* | `ext_landing.db` (`scope_claims`, `landing_queue`, `landing_attempts`) | `CheckpointProvider.compare`, `HostCheckRun`, `EventsSince`, `decision_gates` | Advisory soft **scope claims** (`file`/`glob` leases warning overlapping sibling spawns before conflicts happen); zero-worktree 3-way conflict preflight (`CheckpointProvider.compare` via `git merge-tree --write-tree` or Zonda `pkg/snapshots`); **resumable serialized landing queue** (verify → rebase → re-verify `HostCheckRun` → fast-forward/merge); delegates conflict resolution to a bounded rebase worker or escalates to human `decision_gates`. |
| **`orch.remote`** *(Single-Home Multi-Host Transports & Companion Devices; I-13, R21)* | `ext_remote.db` *(transport reconnect/pair cache)* | `RemoteHostPort`, `environment_links`, `remote_children`, `client_devices`, `EventsSince`, `FleetAttention` | Implements `RemoteHostPort` transports (SSH-first M6, Companion Device Pairing M7, Audited E2E Relay M8), enforces pinned Ed25519 peer identities, runs `PeerSupervisor` owed-stop retries & `lookup_launch` recovery, and forwards cross-host `SecretRequest` answers directly to the remote `SecretVault` (zero DB persistence). |
| **`orch.telemetry`** *(OpenTelemetry & Metrics Exporter; M8)* | *(stateless cursor file / `ext_telemetry.db`)* | `EventsSince(cursor)` | Consumes the Core Event Catalogue (§3.4) from its own durable `(log_run_id, sequence)` cursor and exports structured spans, token/cost metrics, prompt-cache hit rates, and attention latencies off the core writer thread. |

*Reserved Deferred Seam (`DEFER`, M8+):* **Live Thread Handoff** (migrating a thread's home daemon from host A to host B) is explicitly **deferred** until after M6–M7 prove single-home federation (`I-13`), reserving only a future `threads.migrated_to_environment_id` additive column (zero v1 distributed-consensus complexity).

---

## 9. Security, Policy, Budgets & Threat Model

### 9.1 Server-Verified `AuthContext`, Linear `HumanAuthority`, Fail-Closed Policy Engine, Layered Capabilities & Mandatory Budgets (I-10, I-14, DEF-21)

Authority comes **strictly from server-verified `AuthContext`** constructed from the authenticated host/UI session, device token, peer certificate, or MCP bearer token—**never** from wire command fields (`T3/DispatchModeLimit.ts:26-29`):

1. **Principal Separation & Linear `HumanAuthority` Witness (R20 P3, R23):**
   - `Principal.Agent` callers may invoke **only** the narrowed `AgentCommand` enum (`DelegateTask`, `CancelDelegatedTask`, `CancelSpawnGroup`, `MessageTask`, `SubmitRunOutput`, `ReportOutcome`, `ReportProgress`, `ArmWait`, `CancelWait`, `PublishArtifact` [thread/root only], `RetireArtifact`, `AnswerUserQuestion`) and read-only queries; `parent_thread_id`, `parent_run_id`, and `root_thread_id` are bound strictly from `caller.principal`.
   - **`HumanAuthority` Linear Token — Canonical 3-Layer Guarantee (§2.4, `F-02`):** The canonical human-only command set—`AnswerRuntimeRequest`, `AnswerRequestBatch`, `AdjustBudgetScope`, `SetAutomationPaused`, `RedriveEffect`, `DismissEffect`, `PromoteArtifact`, `ApproveReviewGate`, `WaiveReviewGate`, and `ResolveDecisionGate(human_only = true)`—requires `WriteReq.CommitCommand.human_auth = Some(auth)` enforced across three layers: (1) compile-time sealed linear token (cannot be constructed, copied, mutated, or reused outside `orch.core`), (2) CI call-site allow-list restricting `HumanAuthority.from_auth` and `AuthContext.for_human` strictly to authenticated human UI/CLI/device RPC boundary files (§10.4), and (3) runtime re-validation in `StoreWriter` consuming `auth` via `HumanAuthority.redeem` on every path (including `Duplicate`) and verifying `redeemed.device_id == caller.device_id()`.
   - `Command.AnswerUserQuestion` runs on a completely separate handler path from `Command.AnswerRuntimeRequest` (`F-02`) and rejects `Approval` / `SecretRequest` without ever instantiating `HumanAuthority` (R20 P3).
2. **Fail-Closed Policy Engine & Audit Ledger (`approval_decisions`, R20 P3):**
   - Every inbound tool/command/provider permission request is normalized into a typed **`Subject`** (`FileWrite`, `FileRead`, `Command`, `Network`, `McpTool`, `SecretAccess`, `Irreversible`, `UnknownTarget`) and canonical `subject_digest = sha256(subject)`.
   - **Strict Precedence:** **`Deny > AskHuman > Allow`**. Core rules, layered `CapabilityProfile`, and `ExtensionHost` **deny-only** policy hooks (§8.5) evaluate in order; any `Deny` wins immediately. `Subject.UnknownTarget` is **denied** by default.
   - **Timeout Safety (`OnTimeout` has NO `Allow` variant):** Unattended timeouts resolve strictly to `OnTimeout.Deny | PauseThread | CancelRun`—never auto-approving.
   - **Immutable Audit Trail (`approval_decisions`, `F-12`):** Every policy decision (auto-allow, auto-deny, or human answer) writes an immutable `approval_decisions` row recording `(decision_id, request_id, thread_id, decided_at, verdict, decided_by, scope, policy_revision, rule_id, batch_id, subject_digest, subject_json, feedback)`.
   - **Explicit-ID Batch Approval (`AnswerRequestBatch`):** Humans may approve up to `32` pending requests atomically only by enumerating explicit `(thread_id, request_id, expected_subject_digest)` tuples; `OpaqueShell`, `Irreversible`, and `SecretRequest` items are **hard-forbidden** from batch approval and must be reviewed individually!
   - **Run-Scoped Grants & Denial Budget:** A human "allow for this run" grant is scoped strictly to `(run_id, subject_kind, path_or_argv_prefix)` and expires when `run_id` ends. After **`>= 5` consecutive policy denials** within one run, the runtime pauses/blocks the run (`Attention` card) to halt prompt-injected permission probing.
3. **Monotonic Mode Ceilings & Intersecting Layered `CapabilityProfile` (`delegatedTaskModes.ts`, R08/R13/R20, `F-17`):**
   - When parent thread `P` (ceiling `C_p`, mode `M_p`, capability profile `Cap_p`, server `AuthContext` `C_auth`) spawns child `K` under `RoleSpec` `R` with requested mode `M_req`:
     - Effective child mode ceiling `C_k = min_rank(C_auth.runtime_mode_ceiling(), C_p, M_p)` (same monotonic rule for `InteractionMode`: `Plan (0) < Default (1)`).
     - Effective child `CapabilityProfile` is strictly the **intersection** expressed via layer concatenation (`F-17`, since every layer in `CapabilityProfile.layers` must agree per §3.2): `Cap_k.layers = C_auth.capability_ceiling().layers ++ Cap_p.layers ++ [R.layer]` (a child can NEVER widen its parent's file-write globs, network hosts, or tool bitmask!).
     - **`COMMAND` Implies `WRITE`:** A `Plan` / `ReadOnlyQa` profile without `WRITE` capability can never hold `COMMAND` capability (closing shell-based write escapes).
     - Path-scoped globs are evaluated by pure-Blood `orch.core.glob_match` (zero `walk.Glob`, zero `Fs` capability).
4. **Mandatory Hierarchical Budget Envelopes & Durable Global Kill-Switch (I-14, DEF-21, R19):**
   - **Always-On Root Budget:** Every root thread receives a `budget_scopes` row populated from `OrchestratorConfig.default_root_budget` (bounding `turns`, `spawns`, `tool_calls`, `tokens`, `microusd`, and optional `deadline_at`).
   - **Carve vs Share:** Child/group/schedule scopes either **carve** a dedicated sub-budget (`carved = 1`, deducting upfront from parent headroom) or **share** ancestor limits (`carved = 0`, checked atomically across all ancestor scopes in one guarded `UPDATE ... RETURNING`, §4.3 query 6).
   - **Unknown-Never-Zero Pricing (R19 P4):** If `limit_microusd IS NOT NULL` and a provider/model reports `cost_microusd = None` (unknown pricing), the runtime applies a conservative fallback ceiling or fails closed rather than silently accounting `$0`.
   - **80% / 95% / 100% Budget Ladder:**
     - **`80%`:** Emit non-blocking `BudgetWarning` event.
     - **`95%`:** Transition `budget_scopes.state = 'wrap_up'` (blocks new child spawns, injects one `Principal.System` wrap-up steer).
     - **`100%` (or `deadline_at` reached):** Transition `budget_scopes.state = 'latched'`, refuse all new turns, child spawns, `DispatchDueUsageLimit` continuations, and `orch.schedule` fires, and open a Rank-0/1 `attention_items` card. **ONLY `Principal.Human` (`AdjustBudgetScope` with `HumanAuthority`) may raise or unlatch a budget scope!**
   - **Global Automation Pause Kill-Switch (`orch_meta.automation_paused`):** `Command.SetAutomationPaused { paused: true, reason }` (`HumanAuthority`) persists durably across daemon restarts and immediately halts all unattended launches (`orch.schedule`, triggers, usage-limit auto-resumes, remote child launches) while still allowing explicit human interactive inspection and recovery.
5. **Depth, Fan-Out, Cross-Thread & Cross-Host Isolation (I-13, R21):**
   - `MAX_DELEGATION_DEPTH = 4`, `MAX_ACTIVE_CHILDREN_PER_PARENT = 32`, `MAX_ACTIVE_DESCENDANTS_PER_ROOT = 64` (paired with `DelegateLaunchAdmission`, §5.3).
   - Arbitrary `ThreadId` or `TaskId` probing across projects or sibling roots fails with `TaskNotFound` / `ThreadNotFound` (no existence oracle).
   - Companion devices (`client_devices`) carry explicit bitmask `scopes` + `mode_ceiling` + `expires_at` + revocation; remote peers (`Principal.Peer`) enforce the **authority meet (intersection)** of `environment_links.mode_ceiling`, local project policy, and caller ceiling.

### 9.2 Run-Bound Dual-Clock MCP Session Credentials (With Renewal & NTP Skew Tolerance)

When spawning an MCP HTTP/stdio session for a provider child:
- Generate a 256-bit cryptographically random bearer token (`std.sys.Random`), passed **strictly via environment variable or stdin handshake**, never CLI argv or event logs.
- Store only `sha256(token)` + `(issued_wall_ms: i64, renewed_wall_ms: i64, renewed_mono_ns: u64, thread_id, run_id, revoked_at)` in the in-memory `McpSessionStore` (retaining revoked/expired records until thread shutdown so replay attempts log explicit revocation).
- **Run-Bound Lifetime + Automatic Sliding Renewal + Skew Tolerance:**
  - Token lifetime is bound to the live run/session: while the run remains `Starting | Running`, the runtime automatically renews `(renewed_wall_ms, renewed_mono_ns)` every `15 min` (sliding window `RENEWAL_WINDOW_MS = 86_400_000i64`, 24 h max idle without renewal) and revokes the token immediately when the run ends or session detaches. Thus long-running multi-day sessions never lose orchestration tools mid-run.
  - **Dual-Clock Validation (Tolerates Small NTP Backward Steps):**
    ```blood
    const MAX_NEG_SKEW_MS: i64 = 30_000i64          // 30 s negative NTP step tolerance
    const RENEWAL_WINDOW_MS: i64 = 86_400_000i64    // 24 h sliding window while run live

    let wall_delta_ms = now_wall_ms - rec.renewed_wall_ms
    let mono_delta_ms = (now_mono_ns - rec.renewed_mono_ns) / 1_000_000u64
    let valid = wall_delta_ms >= -MAX_NEG_SKEW_MS
        && wall_delta_ms <= RENEWAL_WINDOW_MS
        && mono_delta_ms <= 86_400_000u64
        && rec.revoked_at.is_none()
    ```
    Allowing `-30 s` of wall-clock skew prevents small NTP adjustments right after issue from killing active sessions, while monotonic elapsed time prevents rollback-based infinite extension.

### 9.3 Zero-DB Secret Delivery (`std.crypto.Secret` Vault) & Stateful Streaming Redaction (`StreamRedactor`, DEF-06, R23)

1. **Secrets Never Enter SQLite (`SecretVault` Over Linear `std.crypto.Secret<std.bytes.Bytes>`, DEF-06 / R23):**
   - Plaintext answers to `RuntimeRequestKind.SecretRequest` are **never** written to SQLite, logs, error strings, or `CommandOutputHub`—and NEVER held as plain `str` copies in heap structures!
   - **Exact Deposit & In-Memory Resolution Flow (S6-5, R23):**
     1. Host/UI calls `SecretDeliveryChannel.deposit_secret_answer(move auth: HumanAuthority, command_id, thread_id, request_id, label, move secret: std.crypto.Secret<std.bytes.Bytes>, now_ms)`: registers the linear `std.crypto.Secret<std.bytes.Bytes>` inside the `std.SlotMap`-backed `SecretVault` under a freshly generated one-time `SecretHandleId` (deriving `std.Redacted<str>` redaction needles directly from a scoped borrow inside the vault and registering them with the thread's `StreamRedactor`), then forwards `human_auth: .Some(move auth)` (`F-02`) on `WriteReq.CommitCommand` with `Command.AnswerRuntimeRequest { answer_json: '{"secret_handle_id":"sec_...","label":"..."}' }` containing **only** opaque handle metadata.
     2. When the `Control` lane worker executes `RuntimeRequestRespond` for a `SecretRequest`, it takes ownership of the linear `std.crypto.Secret<std.bytes.Bytes>` **once** via `SecretVault.take_once(handle_id, now_ms)` and transfers `move secret` directly into **`ProviderAdapter.respond_secret_request(session, req_id, move secret)`** (§7.1), which writes the bytes to the provider stream and wipes/drops the `Secret` buffer immediately.
     3. **Zero-DB Cross-Host Secret Forwarding (I-13 / R21):** When answering a remote child's `SecretRequest`, the human client deposits the secret directly into the remote host's in-memory `SecretVault` over the authenticated peer channel; plaintext never touches either host's SQLite DB or event log.
     4. On process restart or `revoke_all()`, every remaining `SlotMap` entry is drained and explicitly wiped/dropped; any pending `SecretRequest` transitions to `Expired` (`response_mode = 'not_resumable'`).

   ```blood
   namespace orch.runtime

   @derive(Eq, Show)
   pub enum SecretVaultError {
       Unauthorized,
       TooShort { min_bytes: u64 },
       HandleNotFound,
       HandleExpired,
       AlreadyConsumed,
   }

   /// Linear secret entry (NO `Show`, NO `Eq`, NO plaintext `str` field; DEF-06 / R23).
   linear struct SecretEntry {
       label: str,
       secret: std.crypto.Secret<std.bytes.Bytes>,
       expires_at_ms: i64,
   }

   /// In-memory one-time linear secret vault backed by `SlotMap` (never persisted to SQLite; DEF-06).
   pub struct SecretVault {
       entries: std.SlotMap<SecretEntry>,
       by_handle: std.SecureMap<SecretHandleId, std.SlotMap.Key<SecretEntry>>,
       default_ttl_ms: i64, // default 300_000 (5 min)
   }

   pub fn SecretVault.new(sip_key: std.crypto.SipKey, default_ttl_ms: i64) -> SecretVault { ... }
   pub fn SecretVault.deposit(
       mut v: SecretVault,
       handle: SecretHandleId,
       label: str,
       move secret: std.crypto.Secret<std.bytes.Bytes>,
       now_ms: i64,
   ) -> () fails { SecretVaultError } { ... }
   /// Consumes and removes linear `Secret<Bytes>` on first delivery (zeroes on expiry/revoke).
   pub fn SecretVault.take_once(
       mut v: SecretVault,
       handle: SecretHandleId,
       now_ms: i64,
   ) -> std.crypto.Secret<std.bytes.Bytes> fails { SecretVaultError } { ... }
   pub fn SecretVault.revoke_all(mut v: SecretVault) { ... }

   /// Canonical host/UI entrypoint requiring linear `HumanAuthority` (DEF-06 / R20 P3).
   pub struct SecretDeliveryChannel {
       vault: std.sync.Shared<std.sync.Mutex<SecretVault>>,
   }

   pub fn SecretDeliveryChannel.deposit_secret_answer(
       ch: SecretDeliveryChannel,
       move auth: HumanAuthority,
       command_id: CommandId,
       thread_id: ThreadId,
       request_id: RequestId,
       label: str,
       move secret: std.crypto.Secret<std.bytes.Bytes>,
       now_ms: EpochMs,
   ) -> SecretHandleId needs { std.tasks.Tasks, std.sys.Random } fails { SecretVaultError, StoreError } { ... }
   ```

2. **Stateful Streaming Longest-First Redaction (`StreamRedactor` — Zero `Show` Derive, Buffer-Reusing `push_chunk`, DEF-06 / R23):**
   - **Full Field Coverage (S6-6):** Redacts `ProviderEvent.TextDelta`, `ToolCallStarted.args_json`, `ToolCallOutputChunk`, `ToolCallFinished.summary_json`, `RuntimeRequestOpened.payload_json`, `last_error`, and `failure_message`.
   - **Minimum Length & 3-Alignment Base64 Cores (S6-6):** Secrets `>= 6` bytes register raw UTF-8, percent/URL-encoded, offset-0 standard & URL-safe base64, and (for `>= 9` bytes) interior base64 cores at offsets 1 and 2, sorted by descending byte length.
   - **Zero Plaintext Formatting Leaks (DEF-06):** `RedactionNeedle` wraps its needle in **`std.Redacted<str>`**, and **NEITHER `RedactionNeedle` NOR `StreamRedactor` derives `Show` or `Eq`** (eliminating accidental secret leaks in test failure diffs or debug logs!). Likewise, `UntrustedText` (§3.1) omits `Show` so untrusted external payloads must be explicitly framed before prompt interpolation.
   - **Reusable Buffer Fast Path (DEF-06 / R23):** `push_chunk` writes into a caller-supplied `mut out: std.bytes.Bytes` buffer (zero heap allocations when `needles.is_empty()` and `out` has capacity; verified via private `@budget(max_heap_allocs: 0)` test wrapper in `*_tests.blood`, §10.4).

   ```blood
   namespace orch.core

   /// Deliberately omits `@derive(Show, Eq)` so redaction needles can NEVER print in logs/diffs (DEF-06).
   pub struct RedactionNeedle {
       pub label: str,
       priv needle: std.Redacted<str>,
   }

   /// Stateful cross-chunk secret redactor (`orch.core`, zero I/O, NO `Show`/`Eq` derive; DEF-06).
   pub struct StreamRedactor {
       /// Sorted strictly by descending inner byte length.
       needles: Vec<RedactionNeedle>,
       max_needle_len: u64,
       tail_holdback: std.Redacted<str>,
   }

   pub fn StreamRedactor.new() -> StreamRedactor { ... }
   /// Registers raw, percent-encoded, and 3-alignment base64 variants (`len >= 6` required).
   pub fn StreamRedactor.register_secret(mut r: StreamRedactor, label: str, secret: view std.crypto.Secret<std.bytes.Bytes>) -> bool { ... }
   /// Appends redacted safe prefix into reusable `out` buffer (0 heap allocs on no-secret fast path).
   pub fn StreamRedactor.push_chunk(mut r: StreamRedactor, chunk: str, mut out: std.bytes.Bytes) { ... }
   /// Flushes remaining `tail_holdback` into `out` at stream EOF.
   pub fn StreamRedactor.flush_eof(mut r: StreamRedactor, mut out: std.bytes.Bytes) { ... }
   /// One-shot redaction for complete JSON/error fields (`args_json`, `summary_json`, `payload_json`, `last_error`).
   pub fn StreamRedactor.redact_complete_str(r: StreamRedactor, text: str) -> str { ... }
   ```

### 9.4 Pre-Decode JSON Byte/Depth Caps & Explicit Per-Type `@std.Json(deny_unknown_fields)` Policy (DEF-06 / R23)

Before invoking any JSON parser on untrusted bytes, `orch.core.json_guard` scans the raw UTF-8 slice in O(n) with zero heap allocation to enforce:
- **Byte cap:** `<= 2 MiB` for RPC/MCP command envelopes, `<= 64 KiB` for `output_schema_json` and `DeliverSignal` payloads, `<= 4 MiB` for provider frames.
- **Nesting depth cap:** `<= 64` brackets/braces (preventing stack-overflow DoS on maliciously nested `[[[[...`).

#### Explicit Non-Recursive `@std.Json(deny_unknown_fields)` & `@derive(std.JsonSchema)` Policy Table

**Verified Blood `0.0.25` Compiler Fact (DEF-06 / R23):** `@std.Json(deny_unknown_fields)` is **NOT recursive**—putting it on an outer `Command` enum does NOT reject unknown keys inside nested structs like `ModelSelection` or `BudgetLimits`! Therefore, `@std.Json(deny_unknown_fields)` MUST be explicitly annotated on **every** wire struct and enum reachable from `Command`, `AgentCommand`, MCP tool arguments, and config files, verified by one unknown-field rejection unit test per reachable wire type (§10.4). All MCP argument structs also derive `@derive(std.Json, std.JsonSchema)` so published tool schemas stay in compile-time lockstep with decoders (R23 P3).

| Boundary | Struct / Payload Family | `@std.Json(deny_unknown_fields)`? | Rationale |
|---|---|---|---|
| **Untrusted RPC / CLI / UI Commands** | `Command`, `AgentCommand`, and **every nested struct explicitly** (`ModelSelection`, `ExecutionModes`, `IsolationKind`, `BudgetLimits`, `JoinSpec`, `CheckSpec`, `BatchApprovalItem`, `ForkPoint`, etc.) | **YES (Explicit on Every Nested Type)** | Reject typos, smuggled privilege fields, and unknown nested keys loudly. |
| **Untrusted MCP Tool Inputs** | All 9 core + 4 deferred/discovery MCP tool arg structs + nested DTOs (`@derive(std.Json, std.JsonSchema)`) | **YES (Explicit on Every Nested Type)** | Prevent prompt-injected agents from smuggling undocumented arguments; return `ToolFailureCode.InvalidInput`. |
| **Trusted Local Config** | `ProviderInstanceConfig`, `OrchestratorConfig`, `IsolationSpec`, `ProvisionStep` + nested structs | **YES (Explicit on Every Nested Type)** | Catch operator config typos at startup instead of silently ignoring security limits. |
| **Dynamic `submit_output` Payload** | Agent-supplied `output_json` | **NO (Runtime Validator)** | Validated against runtime `output_schema_json` (unsupported schema keywords rejected at creation time per §6.5). |
| **Persisted Events & Projections** | `orchestration_events.payload_json`, `threads.payload_json`, `runs.payload_json`, `turn_items.payload_json` | **NO (Permissive + Versioned + `Unknown` variants)** | Rolling upgrades/downgrades must decode rows written by newer binaries without losing unknown fields (`EventSink.ts:342-364`). |
| **Third-Party Provider Wire Frames** | ACP `session/update`, Claude/Codex NDJSON events, MCP tool results | **NO (Permissive `std.json.Value`)** | Upstream providers routinely add fields/event kinds; strict decoding would brick live turns. |

### 9.5 Blood-Specific Hardening Primitives, Pure `glob_match` & Race-Free `ConfinedFs`

- **HashDoS Defense:** All maps indexed by untrusted keys (MCP tool names, JSON object properties in schema validation, `call_id`, `client_request_id`, `ProviderInstanceId`, `EffectId`, `SessionHandleId`) use `std.SecureMap.with_key(rng_key)` backed by explicit `impl std.SipHash` on all ID newtypes (§3.1)—never unseeded `Map`.
- **Removal-Order Preservation:** Any map where iteration/eviction order must survive `.remove()` (e.g., `ShellChangeLog` LRU, `RunMetrics` 4,096-entry dedup FIFO, `ProviderCommitBatch` coalescing order) uses `std.OrderedMap` or explicit `(VecDeque, SecureMap)`—never `std.SecureMap` alone (whose `.remove()` is swap-removal).
- **Pure-Blood Path Globbing (`orch.core.glob_match`, R24):** Role path-scoping rules (`CapabilityProfile` allowed/denied write patterns) use a tiny pure-Blood O(N·M) `glob_match` function inside `orch.core` (`caps: []`, zero `walk` dep, zero `Fs` capability) rather than `std.fs.walk.Glob`.
- **Race-Free Descriptor-Relative Path Confinement (`ConfinedFs`, B10, S6-4 — Host File Ops & `ResolvedPath` Only):**
  - Never import `zonda.doc.verify_existing_child_within_root` into `orch.*`, and never check-then-open by string path.
  - **Scope Note (R15 P4):** With ACP `fs/*` callbacks dropped (§7.3), `ConfinedFs` (`caps: [.Fs, .Libc]` in `apps/zondad/orch` or opt-in `orch.confined_fs`) is used strictly for host-side file inspection, attachment reads, script digest verification (`ProvisionStep`), and producing canonical `ResolvedPath` values for the Policy Engine's `Subject.FileRead` / `Subject.FileWrite` checks.
  - **Symlinked Workspace Root Resolve-Once Rule (S6-4):** `ConfinedFs.open_root(workspace_root)` canonicalizes `workspace_root` **once** at session/project open, then pins the resulting canonical real directory path with `O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC`. Every subsequent relative component walk stays strictly `O_NOFOLLOW` (`openat`/`mkdirat` with `O_CREAT | O_NOFOLLOW` for new files).
  ```blood
  /// Host/opt-in package (`caps: [.Fs, .Libc]`): linear descriptor-confined workspace root (B10, S6-4).
  pub linear struct ConfinedFs {
      priv canonical_root: str,
      priv root_fd: std.os.DirFd,
  }

  @derive(Eq, Show)
  pub enum ConfinedFsError {
      InvalidPath { path: str, reason: str },
      EscapesRoot { path: str },
      SymlinkBlocked { component: str },
      Io { message: str },
  }

  /// Resolves symlinked `workspace_root` ONCE, then pins real path with `O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC`.
  pub fn ConfinedFs.open_root(workspace_root: str) -> ConfinedFs
      needs { std.sys.Fs, std.os.Libc } fails { ConfinedFsError } { ... }
  pub fn ConfinedFs.read_text(fs: ConfinedFs, rel_path: str, max_bytes: u64) -> str
      needs { std.os.Libc } fails { ConfinedFsError } { ... }
  pub fn ConfinedFs.write_text(fs: ConfinedFs, rel_path: str, content: str) -> ()
      needs { std.os.Libc } fails { ConfinedFsError } { ... }
  pub fn ConfinedFs.close(move fs: ConfinedFs) needs { std.os.Libc } { ... }
  ```
- **UTF-8 Slicing Safety:** Every truncation (`submit_output` 2,000-byte rejection message, `CommandOutputHub` 64 KiB wrap, `StreamRedactor` flush boundary, snippet previews) snaps indices via `str.floor_char_boundary(limit)`—never raw byte slicing.

---

## 10. Deterministic Verification & Testing Plan

### 10.1 4-Layer Verification Architecture (L1–L4; Fixing DEF-02 / R24 P1)

Verified in R24, **`bsqlite` cannot execute under `blood test --engine vm`** (and `std.sys.MemFs()` is not a WAL-tested file backing for `bsqlite`). Therefore V3 replaces V2's impossible Profile A with a **4-Layer Verification Architecture** that combines Blood `0.0.25`'s real, compiler-verified strengths:

1. **Layer 1 (L1) — Exhaustive Model Checking & Mutation Verification (`verify` + `verify.assert_all_break`, R23 P4):**
   - Pure `orch.core` state machines (`can_bypass`, `decide_provider_session_transition`, `workState` + `thread_holds`, `ProgressGuard`, `BudgetScope` carve/share math, `DelegatedCompletionCohort` 3 claim rules, `PolicyEngine` precedence, `decide_resume`, `QueuedRunOrder`) are model-checked with Blood's `verify` package (`test_deps: [Dep { name: "verify" }]`), paired with **`verify.assert_all_break`** mutation checks to guarantee every invariant assertion actually detects injected bugs.
2. **Layer 2 (L2) — Seeded Deterministic VM Interleaving Harness (`blood test --engine vm --seeds 64` over `StorePort.Model`):**
   - Uses verified Blood `0.0.25` VM layers: `std.tasks.Tasks.Deterministic`, `std.tasks.SimClock` (or `std.sim.SimClockStore` + `ClockCtrl.set_wall_base(...)`), **`StorePort.Model`** (pure in-memory state machine — **ZERO `bsqlite`, ZERO `std.sys.MemFs()`** inside `--engine vm`!), `ProviderMux.ReplayFake`, `IsolationMux.InMemory`, `CheckpointMux.InMemory`, and `HostTools.Empty`.
   - **Equivalence Proof (`verify.compare`):** A dedicated native equivalence suite runs identical command/event sequences against both `StorePort.Model` and `StorePort.Live` (`bsqlite`) via **`verify.compare`** to prove the VM model never drifts from real SQLite semantics!
   ```blood
   test "30-way parallel delegation + crash recovery is deterministic" {
       provide {
           std.tasks.Tasks.Deterministic,
           std.tasks.SimClock,
           StorePort.Model(),              // Pure model (ZERO bsqlite in --engine vm; DEF-02 / R24 P1)
           ProviderMux.ReplayFake(fixture_script),
           IsolationMux.InMemory(),
           CheckpointMux.InMemory(),
           HostTools.Empty(),
       } {
           let final_state = OrchestratorRuntime.run(test_config_model(), TEST_SIP_KEY) { rt =>
               // Advance virtual clock deterministically across 64 VM seeds; verify invariants
               ...
               rt.shutdown(5_000u64)
               WorkState.ResultAvailable
           }
           assert final_state == WorkState.ResultAvailable
       }
   }
   ```
3. **Layer 3 (L3) — Native `std.sim.SimDisk` WAL Power-Cut Sweeps (R24 P2/P3):**
   - Native `bsqlite` tests over Blood's simulated block device **`std.sim.SimDisk`** inject crash/power-loss cuts at every `fsync` boundary across **every** `WriteReq` variant (`CommitCommand`, `RecordPromptDispatched`, `ClaimEffects`, `SettleEffect`, `BudgetScope` debit, `MintObligationPermit`, `BeginTransferDelivery`, `ApplyCompaction`).
   - Asserts **0/N committed-write loss under `PRAGMA synchronous = FULL`** (vs measured 25/32 loss under `NORMAL`), exact per-`WriteReq` ambiguous-`COMMIT` recovery (§4.4), and `PRAGMA integrity_check == ok` + `PRAGMA foreign_key_check == empty` after every cut!
4. **Layer 4 (L4) — Native `std.tasks.PoolTasks` + `BLOOD_RT_LOCKDEP=1` + `--tsan` + `< 50 MB` RSS Gate (R24 P4/P5):**
   - Runs natively with real OS threads and file-backed `bsqlite` (1 RW `-4096` + 4 RO `-2048` connections):
     - **Cancellation & Drain Suite:** nested Scopes 0–3 inside-out shutdown with a **full `StoreWriter` `Channel<WriteReq>`**, `race` per-effect cancel, `defer` session release, priority `Interrupt`/`Close` slot under saturated 32-entry channel.
     - **Concurrency Sanitizers:** Runs CI with **`BLOOD_RT_LOCKDEP=1`** (dynamic mutex lock-order verification complementing linear `NoLocks`/`ThreadHeld` witnesses) AND `--tsan` (zero data races).
     - **Memory Ceiling Gate (`< 50 MB` RSS):** Spawns 50 idle sessions + 1 RW / 4 RO `bsqlite` pool (`cache_size = -4096 / -2048`) and asserts control-plane resident RSS stays strictly `< 50 MB` (R24 measured 20.3 MB).

### 10.2 Deterministic Replay Fake Adapter (Cursor-Atomic NDJSON Runner)

`orch.runtime.testing.ReplayFakeAdapter` drives provider turns from deterministic NDJSON transcript scripts with explicit synchronization barriers:
- Each script step is `{ "at_attempt": 1, "emit": <ProviderEvent>, "await_cmd"?: "steer"|"interrupt"|"answer", "inject_fault"?: "eof_before_dispatch"|"eof_after_dispatch_before_accept"|"eof_after_accept"|"interrupt_timeout"|"rate_limit" }`.
- Cursor advances atomically under the fake adapter's `Mutex` so multi-turn restarts, `RefusedBeforePrompt` vs `OutcomeUnknown`, steer delivery receipts, launch admission probing, and usage-limit hints replay identically across VM seeds.

### 10.3 Fault Injection Matrix (Including All Required Round-2 Edge Cases)

| Fault Boundary | Injected Failure | Verified Recovery Invariant |
|---|---|---|
| **TX Commit / Receipt Race & Reuse (P2-15)** | Concurrent duplicate `delegate_task` with same `client_request_id` (fresh generated `task_id`/`child_thread_id`/`child_run_id` with same semantic fields vs different prompt, and retry after fan-out cap fills) | Receipt lookup runs before gates and `payload_hash` excludes generated output IDs: retrying with fresh IDs and identical semantic inputs returns `Duplicate` with the original `TaskId` even when cap is full; changing any semantic field returns `Conflict`. |
| **Crash Before `prompt_dispatched_at`** | Kill runtime while `ProviderTurnStart` is `pending` or `running` before `RecordPromptDispatched` | `reconcileAfterProcessLoss` cancels BOTH `pending` and `running` `PROCESS_BOUND` rows; never-dispatched run resends up to `MAX_RESENDS = 3` (skipping stopped runs) via `ProviderTurnRestart`. |
| **Crash / `TransportClosed` After `prompt_dispatched_at`, Before `PromptAccepted` (S6-2)** | Kill runtime or drop provider transport (`TransportClosed` / `OutcomeUnknown`) after `RecordPromptDispatched` (`synchronous = FULL`), before `PromptAccepted` | Active attempt has `prompt_dispatched_at IS NOT NULL && prompt_accepted == 0`: **never retried** (only explicit `RefusedBeforePrompt` may retry); reconciled via strong native ref if available, else held (`status = 'queued', queue_held = 1`) for explicit user review. |
| **Crash Twice During Recovery — All 3 B1 Paths (B1)** | (1) Crash after `ProviderRuntimeContinue` enqueued before attempt allocated; (2) crash after continue attempt dispatched without acceptance (`queue_held = 1`); (3) crash after continue allocated a new attempt before dispatching | Step 2 cancels all unsettled `Turns` effects of `run_id` first, sets `dedupe_key = "continue:" + run_id`, NEVER uses `ProviderTurnRestart` if ANY earlier attempt had `prompt_dispatched_at IS NOT NULL`, guards execution on `status == Starting && queue_held == 0 && attempt matches`, and passes the two-way post-recovery assertion (`1` unsettled start/restart/continue per `starting` run, `0` for all other runs). |
| **Crash After `PromptAccepted` (Strong vs Weak Ref)** | Kill runtime mid-stream (1x, 2x, 3x, 4x) | Strong ref resumes up to `process_loss_count == 3`; 4th crash finalizes `Failed("continuation_budget_exceeded")`. Weak ref finalizes immediately without blind resend. |
| **Nested Inline `mode: "wait"` Success (B4, `F-17`)** | Parent (itself a delegated child) calls `delegate_task(mode: "wait")` and grandchild returns inline within `timeout_ms` (followed by a process restart) | `AcknowledgeTask` commits `Pending → Acknowledged` before inline return; parent reaches `WorkState.ResultAvailable` with zero wake run and zero duplicate re-delivery after restart. Losing race to cohort claim returns result without mutating claim. |
| **Crash During `mode: "wait"`** | Kill runtime while parent waits on `SettledOnly` child (and child finishes before or after restart) | Startup Step 1b upgrades all undelivered `SettledOnly` tasks to `Always` before lanes open; parent cohort receives result exactly once—zero stranded results. |
| **Depth-3 Cancel Middle Thread (B5)** | Root spawns Middle → Middle spawns Leaf → cancel Middle while Leaf is active / pending | Stop TX moves Middle's `Pending`/`Claimed` leaf tasks to `Disposed` (and late-settling Leaf goes straight to `Disposed`); Middle transitions to `WorkState.ResultAvailable` and Root receives a terminal result instead of waiting forever. |
| **Usage-Limit Parked Child Under `wait` & `async` (B6)** | Child hits `UsageLimitHint` under BOTH `mode: "wait"` and `mode: "async"` (plus crash while 30 children parked) | `work_state` stays `WorkState.Working` while `usage_limit_resume_at IS NOT NULL`; child is NEVER reported finished early; `DispatchDueUsageLimit` transitions smoothly to linked continuation run; restart re-arms `DueHintScheduler` without burning continuation budget. |
| **Reuse Thread After Cancel (B7, `F-17`)** | Cancel a delegated child (and a root thread), then reuse child via `reuse_child_thread_id` (and send new `SubmitMessage` on root) while a delayed `DelegatedTasksStop` runs | Accepted new work clears `stop_requested = 0` (when no ancestor stop is active) and bumps `stop_epoch` + `created_at_stop_seq`; reused thread can delegate, recover from crashes, and resume usage limits; stale `DelegatedTasksStop` ignores runs with `created_at_stop_seq > target_stop_seq`. |
| **Control & Provider-Quota Starvation (B8)** | (1) Queue 100 `other` control rows ahead of 1 `ProviderTurnInterrupt`; (2) queue 100 `Turns` rows for a rate-limited provider ahead of 1 healthy-provider row | `idx_effect_runnable_heads_claim` claims `admission_class = 'interrupt'` immediately via reserve, and keyset-paged quota filtering (<= 16 pages x 32 rows) claims the healthy provider immediately with zero starvation. |
| **Shutdown With 30 Idle ACP Sessions (B9)** | Open 30 idle ACP sessions + 1 active session with mismatched `interrupt_turn`, then trigger `rt.shutdown(grace_ms)` (verified in `b2-proto/`) | `AcpPrioritySlot.close` beats `interrupt_turn`, mismatched `turn_id` is ignored, idle actors wake via 20 ms `recv_timeout` + `Sink.close`, and Scope 2 joins all 30 sessions cleanly with zero hang. |
| **Outbox Process-Loss Split, `crash_loop` & Exhaustion (DEF-16)** | Crash with all **24** `EffectKind`s in `pending` and `running`; crash repeatedly on a poison-pill `REPLAY_SAFE` effect until `attempt_count >= max_attempts`; exhaust `CheckpointCapture`, `ProviderTurnStart`, `IsolationPrepare`, and `ObligationUndo` | Exact **7** `PROCESS_BOUND` (`pending` + `running`) → `cancelled`; exact **17** `REPLAY_SAFE` (`running`) → `pending` unless `attempt_count >= max_attempts` → `failed(crash_loop)` with atomic settlement. Clean shutdown refunds in-flight attempts. `ObligationUndo` is never cancelled by thread stop; operator `RedriveEffect`/`DismissEffect` resolves dead-letter rows. |
| **Held Delegated Child First-Run & Reused (DEF-01)** | Crash or `OutcomeUnknown` on a delegated child run (`user_authored = 0`) on both first-run AND `reuse_child_thread_id` | Run holds with `queue_held = 1, hold_reason = outcome_unknown`, durable `thread_holds('held_run:<run_id>')` keeps `work_state = Working` (`WaitReason.HeldRunReview`), opens Rank-1 attention item, and NEVER prematurely reports `ResultAvailable` to parent! |
| **RuntimeRequestRespond Bypass & Crashed Answer Recovery (DEF-09)** | (1) Enqueue `ProviderTurnSteer` while turn is paused awaiting human `Approval`, then submit `AnswerRuntimeRequest`; (2) crash after `AnswerRuntimeRequest` commits (`answer_delivery = 'recorded'`) before `RuntimeRequestRespond` delivers | (1) Bypass 4 + `Control`/`Interrupt` reserve lets `RuntimeRequestRespond` run immediately ahead of `ProviderTurnSteer`; (2) startup marks `answer_delivery = 'undeliverable'` while **preserving `status = 'answered'` and `answer_json`** and opens a Rank-1 attention card. |
| **Backup-Restore Event Cursor & Remote Peer Marker (DEF-10 / R21)** | Snapshot `orch.db`, advance to seq 100, restore snapshot to seq 40, restart daemon, reconnect client & remote parent holding `(old_log_run_id, 90)` | Fresh `event_log_runs.log_run_id` causes `decide_resume` to emit `NeedsResync { reason: "log_run_diverged" }` immediately (zero silent missed events!). |
| **Context Transfer Crash (`uncertain` Guard, DEF-11 / I-15)** | Crash between `BeginTransferDelivery` (`status = 'delivering'`) and `PromptAccepted` | Startup marks `context_transfers.status = 'uncertain'`. `BeginTransferDelivery` **REFUSES** to resend into the same `delivery_native_ref` (SQL guard returns 0 rows) and succeeds ONLY after opening a brand-new native session! |
| **Fork Surviving Parent Rollback, Compaction & Purge (DEF-12 / I-15)** | Fork thread B from thread A at run 2; compact A, roll back A, then `DeleteThread` + `PurgeDeletedThread` on A | `thread_history_members` keeps run 2 pinned; `PurgeDeletedThread` skips pinned runs (returning `deferred_pinned_runs > 0`), B's `ThreadHistoryPage` stays intact, and deleting B later triggers final purge of A's deferred runs. |
| **Overlap-Aware Checkpoint Restore (DEF-13 / R07, R10)** | Thread A and Thread B both touch shared workspace; Thread B finishes first; user calls `RollbackThread(A, restore_files = true)` with `per_file_cas = false` vs `true` | `checkpoints.overlapped_run_ids_json` records finished sibling B; `per_file_cas = false` fails closed with `OverlapConflict`; `per_file_cas = true` restores only non-conflicting files whose SHA-256 still matches A's post-turn hash. |
| **IsolationPrepare & ObligationUndo Crash + Inspect-Before-Reclaim (DEF-14 / R16, R18)** | (1) Crash mid-`IsolationPrepare`; (2) `DeleteThread` on worktree with dirty/untracked files (`discard_uncommitted = false`) | (1) `AbortObligationScope` executes stop-exempt `ObligationUndo` and sweeps orphan `orch:` locks; (2) `inspect` detects dirty/untracked files, refuses removal (`DirtyWorkspaceRefused`, minting no `ExitProof`), leaves the workspace intact on disk (zero auto-commit bloat), and opens an `attention_items` card with `risk_digest` until the human confirms discard or cleans up. |
| **Suspend 30 s Timer & Scoped Clock-Setback Clamp (DEF-15 / R03, R19)** | (1) Advance wall clock +2 h while monotonic stays flat (laptop suspend); (2) step wall clock backwards by 10 s while a 12-hour `due_timers` / `usage_limit_resume_at` and a retry backoff exist | (1) 30 s `DUE_HINT_MAX_SLEEP_NS` wakes and fires overdue timers promptly; (2) `RescheduleAfterClockSetback` clamps ONLY retry-backoff `effect_outbox.available_at` and NEVER touches `due_timers`, `durable_waits`, or `usage_limit_resume_at`! |
| **Principal-Gated Stop Clearing & Global `stop_seq` (DEF-07, DEF-08)** | Human stops root thread (depth 3 tree); `orch.schedule` (`Principal.System`) tries to submit message; human later resumes; delayed `DelegatedTasksStop` rescans | `Principal.System` is refused while `stop_requested = 1`; human resume clears stop and stamps `created_at_stop_seq > target_stop_seq`; stale cascade ignores newer runs across all depths. |
| **Hierarchical Budgets, Kill-Switch & `ProgressGuard` (I-14, DEF-21)** | (1) Carved & shared child scopes hit 80% / 95% / 100%, including `DispatchDueUsageLimit` & `orch.schedule` attempts; (2) toggle `SetAutomationPaused(true)` + restart; (3) inject 3-step tool-call loop | (1) 95% enters `wrap_up`, 100% latches and refuses all continuations/spawns until human `AdjustBudgetScope`; (2) `automation_paused` persists across restart and blocks unattended launches; (3) `ProgressGuard` nudges once then fails run as `stuck`. |
| **Native Child Holds & Crash Clear (DEF-04, `F-07`)** | Provider emits `NativeChildWorkSnapshot(state = running, holds_completion = true)`, parent turn ends, then daemon crashes | Before crash, `work_state = WaitingForChildren` (`process_bound` `thread_holds`); after crash recovery, `process_bound` hold is cleared and `native_child_runs` rows with `state IN ('running', 'requires_action')` are marked `state = 'cancelled'` so thread never wedges. |
| **Retryable `RefusedBeforePrompt` + Crash (`F-01`, `N-05`)** | `start_turn` returns `StartTurnOutcome.NotSent { refused, retryable: true }`, `RecordPromptRefused` records `attempt.status = 'refused'` and enqueues `ProviderTurnRestart`, then daemon crashes before next attempt dispatches | §8.1 excludes `status = 'refused'` attempts from earlier-dispatch predicates so Row 2 safely rewinds up to `restart_resend_count < 3` (never falsely holding under Row 3); `retryable: false` or `restart_resend_count >= 3` fails via `failStartingRun`. |
| **Extension Crash Between Local Commit & Core Send + Workflow Prompt Edit (DEF-17 / I-16)** | (1) Kill `orch.schedule` after committing local intent before sending `Command.SubmitMessage`; (2) edit prompt in reducer `WorkflowDef` and re-run | (1) Restart replays identical `stable_command_id` -> `command_receipts` deduplicates; (2) prompt hash change invalidates activity cache key and re-executes step cleanly. |
| **Remote Child Uncertain Launch & Owed Stop After Parent Delete (I-13 / R21)** | Drop SSH transport mid-`launch_child`; delete parent thread while remote peer is offline; reconnect peer | Retry calls `lookup_launch(launch_id)` first (zero duplicate launch); `remote_children` outlives parent deletion and delivers `stop_child(stop_generation)` until confirmed. |
| **Stop Parent While Child Is Spawning** | Parent calls `task_cancel` / `InterruptRun` concurrently with child calling `delegate_task` | Cascade TX sets durable `threads.stop_requested = 1` + global `stop_seq` on descendants; under-lock ancestor gate rejects grandchild spawn; rescanning `DelegatedTasksStop` guarantees zero escaping grandchildren. |
| **50,000 Pending Effects With Blocked Head (S6-8)** | Enqueue 50,000 pending effects across 1,000 threads (`<= 50` unsettled/thread; `MAX_UNSETTLED_EFFECTS_PER_THREAD = 256`) behind blocked heads plus 10 runnable threads | `effect_runnable_heads` non-partial index trims in O(log N) per class, per-thread head recompute stays O(U_thread) (`<= 256`), serving runnable threads immediately without approaching `bsqlite`'s `MAX_INDEX_IDS`. |
| **Shutdown With Full `StoreWriter` Channel** | Fill `StoreWriter`'s `Channel<WriteReq>` and invoke `rt.shutdown(grace_ms)` natively (`PoolTasks`) | Nested Scopes 0–3 cancel only Scope 3, close channels inside-out, drain all pending final commits and `wal_checkpoint(TRUNCATE)` without `ChannelClosed` or deadlock. |
| **Ambiguous `COMMIT` & `SimDisk` Power-Cut Sweep (S6-1, R24)** | Inject power-cut / I/O error at every `fsync` boundary on `std.sim.SimDisk` for `CommitCommand`, `RecordPromptDispatched`, `ClaimEffects`, and `SettleEffect` | `PRAGMA synchronous = FULL` achieves 0/N committed-write loss; `StoreWriter` stops publishing, closes & reopens RW handle, executes per-variant durable re-read, never strands `running` effects, and passes `PRAGMA integrity_check`. |
| **Depth-3 Async Delegation Chain** | Root spawns Child A (`async`) → Child A spawns Grandchild B (`async`) → Child A's turn finishes while B still runs | Child A stays `WorkState.WaitingForChildren` until B reaches `ResultAvailable` and A completes its cohort wake; Root never receives an early partial result. |
| **`mode: "wait"` Timeout / Cancel Race** | Child finishes 1 ms before or after wait timeout | Uninterruptible `defer` upgrades `completion_wake = Always`; parent receives result exactly once (no duplicate wake, no stranded result). |
| **Stop vs Late Provider Completion** | `InterruptRun` races `TurnCompleted` on same `attempt_id` | CAS `writeIfRunCurrent` + unpaired `InterruptRequest` suppresses `Completed`, finalizes `Interrupted`, cancels queued steers. |
| **Event Pruning vs Stale Subscriber** | Prune events through seq 500; reconnect client at seq 100 | `event_log_pruned_through = 500` persisted before delete; subscriber forced to full bounded snapshot resync. |

### 10.4 Concurrency Fuzzing, Rebuild-Compare, Wire Strictness, SQL & Allocation Budgets

1. **30-Way Parallel Fan-Out `--seeds 64` L2 VM Test:** Root coordinator spawns 30 parallel subagents (within default `32/parent`, `64/root` caps, paced by `DelegateLaunchAdmission`; mix of `async`, `wait`, `spawn_groups` joins, nested depth 3, escalated `UserQuestion`s answered via `pending_request`, mid-flight `task_cancel`, and `InterruptRun`) under `blood test --engine vm --seeds 64` over `StorePort.Model`, asserting zero lock-rank violations, zero linear handle leaks, batched cohort delivery counts, and **`work_state == WorkState.ResultAvailable`** at quiescence for every thread that executed work runs (P2-21).
2. **Rebuild-and-Compare & `StorePort` Equivalence Suite (Appendix A #1/#3, DEF-02):** After every fuzz/recovery run, reconstruct `threads.work_state`, `threads.latest_turn_ordinal`, `effect_runnable_heads`, `attention_items`, `budget_scopes` rollups, `thread_holds`, `thread_history_members`, and `thread_search_docs`/`thread_search_fts` from raw authoritative tables and assert 100% equality plus `PRAGMA integrity_check` and zero FK violations (including verifying FK-safe `PurgeDeletedThread` skipping fork-pinned runs and `PruneSettledOutbox`, S6-12), plus `verify.compare` proving `StorePort.Model` ≡ `StorePort.Live` (`bsqlite`) and `verify.assert_all_break` mutation tests (R23 P4).
3. **Exhaustive Policy & Wire-Strictness Tests:**
   - **Transition Policy Table Test (P1-1, B3):** Exhaustive matrix over `(target_available × live_session_exists × same_driver × same_continuation_key × same_instance × same_model × same_runtime_mode × same_workspace × has_strong_native_ref × caps)` verifying max-severity composition, zero masked privilege reductions, and explicit B3 rows.
   - **Explicit Per-Type `deny_unknown_fields` & `JsonSchema` Suite (DEF-06, P2-18):** One unit test per struct/enum reachable from `Command`, `AgentCommand`, and MCP tool arguments verifying unknown keys fail decoding (since Blood `0.0.25`'s `deny_unknown_fields` is non-recursive!).
   - **Schema Keyword, Secret, Authority Allow-List & `Show`-Absence Tests (DEF-06, `F-02`, P2-20, S6-6):** Verify unsupported Draft 2020-12 keywords fail at creation time; verify secrets split across 2-byte chunks, 3-alignment base64 cores, URL-encoded forms, and `args_json`/`summary_json`/`payload_json` never appear in DB/WAL/`CommandOutputHub`; verify `RedactionNeedle`, `StreamRedactor`, `OpenSessionReq`, `SecretEntry`, and `UntrustedText` do NOT implement `Show`; and run a **CI source allow-list test (`F-02`)** verifying that calls to `HumanAuthority.from_auth` and `AuthContext.for_human` appear ONLY inside the explicitly allow-listed authenticated human RPC boundary files (same repo idiom as the `avformat_open_input` source guard).
4. **SQL Statement-Count & Byte-Transfer Budgets (S6-8, S6-11):** Instrumented `StoreWriter` / `StoreReaderPool` asserts:
   - Single command commit: `<= 12` SQL statements.
   - `ProviderCommitBatch` of 64 streaming deltas: `1` transaction, O(chunk) `turn_item_chunks` inserts (`<= 12` statements on `<= 4` runs; `<= 3` statements/unit worst case).
   - Claiming from 50,000 pending effects (`1,000` threads, `<= 50`/thread; cap `256`/thread): O(log N) via `effect_runnable_heads` (`<= 2` statements/claim; `<= 16` keyset pages under active `QuotaFilter`).
   - Cold bounded thread open: `<= 6` queries and `<= 512 KiB` wire snapshot bytes; `ThreadHistoryPage` over forked threads: `< 1 ms` (`<= 8` runs/page).
5. **`INDEXED BY` & Query Plan Verification:** Run every `INDEXED BY` query directly on `bsqlite` AND verify non-partial trimmed `ORDER BY ... LIMIT` plans (including ranked FTS5 `ORDER BY bm25(...)` on table name, R24 §1.3).
6. **`@budget(max_heap_allocs: 0)` Strictly in Private Test Wrappers (DEF-03 / R23):**
   Because Blood `0.0.25`'s `@budget` aborts with exit 101 and skips `defer` on violation, **ZERO production functions carry `@budget`**. Instead, `*_tests.blood` defines private `@budget(max_heap_allocs: 0)` test wrapper functions calling `can_bypass`, `decide_provider_session_transition`, `last_queue_position`, `steer_queue_position`, `move_queued_run_position`, `runtime_mode_rank`, `schedule.Driver.step`, `ProgressGuard.observe`, and `StreamRedactor.push_chunk` (with pre-allocated `out: std.bytes.Bytes` on the no-secret fast path), enforcing zero-alloc regressions in CI with zero production trap risk!
7. **Soak & Memory Tests (L4):** 10,000-turn simulated soak (L2 VM + L4 native file-backed WAL soak) verifying WAL frames stay strictly `< 65_536`, `CommandOutputHub` `<= 64 KiB/call`, `LiveStreamBudget` `<= 8 MiB/subscriber`, `FleetAttention` `<= 2 MiB/subscriber`, control-plane RSS `< 50 MB` with 50 idle sessions (R24), and `event_log_pruned_through` advances smoothly.

---

## 11. Zonda Subagents Integration Blueprint & Phased Delivery Plan

### 11.1 Layer Placement & Canonical Ownership (`docs/adr/0001`, `docs/invariants.md`)

```
L0  zonda.time
L1  zonda.doc
L2  zonda.engine
L3  render, media, zonda.snapshots
L4  zonda.proto, zonda.plugins, zonda.redact, zonda.secrets, zonda.skills
L4b orch.core, orch.mcp (+ vendored Blood mcp/jsonrpc), orch.store, orch.runtime, orch.extensions  <-- ZERO zonda.* deps
L4c orch.schedule, orch.workgraph, orch.candidates, orch.panels, orch.teams, orch.landing, orch.remote, orch.telemetry (I-16 extensions)
L5  zonda.acp (stays pure; zero orch.* / zero zonda.engine), zondad (wires apps/zondad/orch/*)
L6  zonda_ui (ONLY talks to zondad over daemon RPC; NEVER imports zonda.engine or orch.store)
```

**Canonical Ownership Preserved:**
- `orch.*` owns thread/run/task/outbox/cohort/attention/budget/artifact state machines and `orch.db` (`bsqlite`).
- `zonda.acp` remains the sole canonical ACP protocol wire client—upgraded in the mandatory 5-step order (§7.3: **Step A `sessionId` routing + post-turn path FIRST**, then `subagents`, `systemPrompt`/options, `session/fork`, v2 preview; **dropping ACP `fs/*`**). Never imports `orch.*` or `zonda.engine`.
- `apps/zondad/orch/` is the thin Zonda host composition root that:
  1. Generates `std.crypto.SipKey.random()` (`std.sys.Random`) and injects it into `orch.store`.
  2. Composes `ProviderMux` (wiring `ZondaAcpProviderAdapter`, native `ClaudeCode`, native `Codex`), `IsolationMux` (`Shared` + `GitWorktree` + `Host { name: "zonda_workspace_lock" }`), `CheckpointMux` (`Host { name: "zonda_snapshot" }` wrapping `pkg/snapshots`), `HostTools` (exposing Zonda timeline/media/secret tools through `orch.mcp`'s `tool_search`/`tool_call`), `RemoteHostPort` (`orch.remote`), and `ConfinedFs` (host file ops & `ResolvedPath`).
  3. Maps Zonda's `Gate.check`, `Caller`, and `Seat` into server-verified `AuthContext` (`Principal.Human` + linear `HumanAuthority` for UI/CLI/device RPC, `Principal.Agent` for MCP seats) and shares **one daemon-wide `DelegateLaunchAdmission`** + **merged `FleetAttention` inbox** across all open projects in `zondad`!

### 11.2 Upgrading `apps/zondad/chats/keeper.blood`

Today `apps/zondad/chats/keeper.blood` owns a single flat in-memory chat session per project with ephemeral turn state. Integration upgrades `keeper.blood` in stages:
1. Back each Zonda project with `.zonda/orch.db` (WAL mode, `synchronous = FULL` default / `NORMAL` text-delta path, `wal_autocheckpoint = 0`, `cache_size = -4096 / -2048` keeping daemon control-plane RSS `< 50 MB`, host-injected `SipKey`).
2. Wrap `zonda.acp.AcpSession` inside `ZondaAcpProviderAdapter` (Scope 2 `SessionSupervisor` actor + `AcpPrioritySlot` + 20 ms `next_item_within` slices per §7.3), keeping `keeper.blood` as the facade for existing `zonda_ui` chat RPCs while delegating turn execution, interrupts, steers, budgets, attention, and recovery to `OrchestratorRuntime`.
3. Stream both the Thread Detail stream (`StreamFrame.Handshake` with `StreamCursor { log_run_id, sequence }` and `offset_encoding: Utf8Bytes`) AND the separate conflating **`FleetAttention` stream** out through `zondad`'s UI notification transport so `zonda_ui` renders live subagent trees, `workState` + `WaitReason` badges, held recovery runs, budget meters, and human-only approval cards without ever touching `zonda.engine`.

### 11.3 Avoiding the `Edits` Queue Deadlock (`ToolHome.Orchestrator`)

In `apps/zondad/mcp/routes.blood`, `.Turn` tools are serialized through the per-project `Edits` queue (1 active job per project). If `delegate_task(mode: "wait")` or `task_status` ran inside `.Turn`, a coordinator waiting for a child subagent that calls an edit tool would **deadlock** (`parent holds Edits → child waits for Edits`).

**Fix (Canonical Pattern from `apps/zondad/mcp/code_mode.blood`):**
- Introduce `ToolHome.Orchestrator` (off-queue, analogous to `ToolHome.CodeMode`) for all **9 core orchestration tools** (`delegate_task`, `task_status`, `task_cancel`, `pending_request`, `orchestrator_capabilities`, `submit_output`, `report_outcome`, `wait_for`, `artifact`) plus deferred `report_progress`, `message_task`, `tool_search`, and `tool_call`.
- Orchestration handlers **never** hold the `Edits` mutex while awaiting child runs or DB/provider I/O. Only concrete document-mutating tools (`EditTimeline`, `ApplyProposal`, etc.) enter the `Edits` queue.

### 11.4 Closing the `AcpSession` `supports_mcp_http` Gap (`AcpMcpStdioBridge`)

`pkg/acp/client.blood` (`session_new`, L502–508) currently omits `.Http` MCP servers when an ACP agent does not advertise `mcpCapabilities.http`, and `apps/zondad/chats/keeper.blood` (`ChatDesk.open_session`, L158) revokes the `Seat` token in that case—leaving stdio-only ACP agents unable to call Zonda or orchestration tools.

**Fix:**
1. Ship a tiny built-in stdio bridge subcommand (`zondad --mcp-stdio-bridge` or standalone `zonda-mcp-bridge`) speaking MCP JSON-RPC 2.0 over stdin/stdout and forwarding authenticated requests to `zondad`'s local loopback/Unix-socket MCP endpoint.
2. Pass the run-bound dual-clock session bearer token (§9.2) strictly via `ZONDA_MCP_SESSION_TOKEN` env var (never argv; held as `std.Redacted<str>`).
3. In `ZondaAcpProviderAdapter.open_session`: if the ACP agent advertises `mcpCapabilities.http`, register the direct `.Http` MCP server; otherwise register the `.Stdio` `AcpMcpStdioBridge` entry. Both paths share identical `Seat` / `Caller` / `AuthContext` / `Gate.check` authorization and revocation lifecycles.

### 11.5 Preserving `Gate.check`, Unifying `WorkerRole` with `RoleSpec`, Zonda Semantic Rebase & `pkg/skills` Extensions (AppA-4)

Zonda edits a single creative-studio project document (`zonda.json` + timeline + media assets) rather than a Git repo with arbitrary parallel worktrees. Per Appendix A #4, M4 uses **`Edits` serialization plus base-revision staged proposals** (no CRDT), unified directly with core `RoleSpec` & `CapabilityProfile` (§9.1):

**Creative-Studio `RoleSpec` Profiles (`apps/zondad/mcp/caller.blood`, unified with core `CapabilityProfile`):**

| Zonda `RoleId` | Core `ExecutionModes` & `CapabilityProfile` | Allowed Zonda Tools (`sort_tool` + `Gate.check`) | Concurrency with Siblings |
|---|---|---|---|
| `zonda.read_only_qa` | `InteractionMode.Plan` + `RuntimeMode.ApprovalRequired` (`READ` only, zero `WRITE`/`COMMAND`) | Read-only project inspection, transcript/scene search, frame/waveform inspection, QA checks, `submit_output`, `report_outcome`. **Zero** `Edits` mutations. | **Full parallel** (up to 30 concurrent QA/caption/review subagents). |
| `zonda.media_job` | `InteractionMode.Default` (narrowed to `.Job` tools + staged media cache paths) | Off-document media pipelines (transcribe, render preview, asset import/probe into staged media cache) + `artifact(publish)` + `submit_output`. | **Full parallel** (runs on `.Job` workers, never mutates `zonda.json` directly). |
| `zonda.writer` | `InteractionMode.Default` + inherited `RuntimeMode` ceiling + `WRITE` scoped to project doc | Direct document mutations serialized via `Edits` queue, OR staged `proto::Transaction` proposals carrying explicit `base_revision: u64` (refused with `ToolFailureCode.Conflict` if stale). | **Serialized** through `Edits` queue, OR parallel proposal generation with optimistic `base_revision` / **Zonda semantic rebase** (`orch.landing` host adapter). |

- **Zero-Worktree Spotlight Candidates (`ProjectStore.preview` + `orch.candidates`):** For creative-studio Best-of-N edits (e.g., 3 competing rough cuts or color grades), Zonda evaluates candidate `proto::Transaction` proposals in memory via `ProjectStore.preview` + rendered preview frames pinned as `artifacts`—achieving Best-of-N comparison with **zero worktree copy overhead**!
- **`TurnChanges` & `pkg/snapshots` Coordination (`CheckpointProviderKind.Host { name: "zonda_snapshot" }`):**
  - `ZondaSnapshotCheckpointProvider` binds each `zonda.writer` run's pre-turn baseline and post-turn snapshot in `pkg/snapshots` (`history.db`, `MAX_SNAPSHOTS = 1024`), adding a `pinned` flag so active baselines referenced by `checkpoints.pinned = 1` are never evicted by LRU retention.
  - `isCheckpointRestoreIsolated` checks both active `zonda.writer` runs AND `checkpoints.overlapped_run_ids_json` (DEF-13) before restoring a snapshot.
- **`pkg/skills` Orchestration Extensions (R04/R13):** Extend Zonda's existing `pkg/skills` frontmatter with optional `path_triggers` (glob match via `orch.core.glob_match`), `deny_tools`, `required_inputs`, and `output_schema`. Critically, **`allowed-tools` in a skill is strictly narrowing (intersected with `CapabilityProfile`)—a skill can NEVER grant tools or elevate `RuntimeMode` above `AuthContext`!**

### 11.6 Phased Vertical Delivery Plan (M1–M8)

Each milestone is a self-contained vertical slice passing `tools/heavy tools/blood test` with zero dead code:

| Phase | Packages / Scope | Deliverable & Verification Gate |
|---|---|---|
| **M1: Core + `bsqlite` Store + `StorePort`** | `pkg/orch_core`, `pkg/orch_store` | Validated transparent IDs (`impl std.SipHash`), `UntrustedText` (no `Show`), `AuthContext` + linear `HumanAuthority` + `NoLocks`/`ThreadHeld` + `ClaimedRun`/`BarrierReceipt`/`DispatchedRun`, `Command`/`AgentCommand` (explicit per-type `deny_unknown_fields`), 24 `EffectKind`s + 4 bypasses, fail-closed JSON Schema subset validator, `ProgressGuard`, v1 `bsqlite` DDL (100% named `CONSTRAINT ck_*`, 0 triggers, 0 expr indexes, `event_log_runs`, `thread_holds`, `spawn_groups`, `durable_waits`, `decision_gates`, `due_timers`, `attention_items`, `approval_decisions`, `check_receipts`, `budget_scopes`, `isolation_workspaces`, `obligations`, `resource_leases`, `artifacts`, `context_transfers`, `thread_history_members`, `compaction_jobs`, `environment_links`, `remote_children`, `client_devices`, ranked FTS5), `StorePort` (`Live` + `Model` + `verify.compare`), L1 `verify` + `assert_all_break`, L3 `SimDisk` power-cut sweeps (`synchronous = FULL`), private `@budget` test wrappers. |
| **M2: Runtime Engine + L2/L4 Verification** | `pkg/orch_runtime` | Nested Scopes 0–3 + inside-out shutdown, repeatable cap-1 wake `Channel<()>`, `race` per-effect cancel, 4-lane Effect Outbox (24 kinds, claim-time `attempt_count`, `crash_loop`, stop-exempt `ObligationUndo`, `RedriveEffect`/`DismissEffect`), `DelegateLaunchAdmission`, `ProviderMux`, `schedule` retries (`.capped` before `.jittered`) + `RetryBudget`, `ProviderCommitBatch` (`NORMAL` strictly for text deltas), `CommandOutputHub`, `LiveStreamBudget` (`StreamCursor` + `decide_resume` + separate `FleetAttention` stream), `DueHintScheduler` (30 s suspend cap + scoped clock-setback clamp), `ReplayFakeAdapter` L2 VM `--seeds 64` suite + L4 native `PoolTasks` + `BLOOD_RT_LOCKDEP=1` + `--tsan` + `< 50 MB` RSS gate. |
| **M3: Subagent Protocol, Policy, Budgets, Attention & MCP** | `pkg/orch_mcp` (+ vendored `mcp`/`jsonrpc`), `pkg/orch_runtime` | 9 Core Tools (`delegate_task`, `task_status` with `WaitReason`/`explain`, `task_cancel`, `pending_request`, `orchestrator_capabilities`, `submit_output`, `report_outcome`, `wait_for`, `artifact`) + deferred `report_progress`/`message_task`/`tool_search`/`tool_call` (`@derive(std.JsonSchema)`, fixed session tool list) + upgraded `HostTools`, `spawn_groups` joins, `decision_gates`, `attention_items` (2 s debounce + `MarkSeen`), Fail-Closed Policy Engine + `approval_decisions`, Mandatory Hierarchical `BudgetScope`s + `automation_paused` kill-switch, `SecretVault` (`std.crypto.Secret<Bytes>`) + `StreamRedactor` (no `Show`), 30-way parallel fan-out L2 VM test. |
| **M4: Zonda ACP Step A & Daemon Integration** | `apps/zondad/orch`, `pkg/acp` (Step A–D), `pkg/snapshots` (pinning), `pkg/skills` | `pkg/acp` Step A (`sessionId` routing + post-turn path FIRST; ACP `fs/*` dropped), `ZondaAcpProviderAdapter` (Scope 2 `SessionSupervisor` + `AcpPrioritySlot`), `AcpMcpStdioBridge`, `ConfinedFs` (host file ops / `ResolvedPath`), `ToolHome.Orchestrator` off-queue routing, unified Zonda `RoleSpec`s (`zonda.read_only_qa`, `zonda.media_job`, `zonda.writer`), `ZondaSnapshotCheckpointProvider` (overlap-aware), daemon-wide shared account admission + merged `FleetAttention`, live `zonda-mock-acp` acceptance tests. |
| **M5: Native Adapters, Durable Workspaces, Context & First-Wave Extensions** | `pkg/orch_extensions`, `pkg/orch_schedule`, `pkg/orch_workgraph`, `apps/zonda_ui` | Native `ClaudeCode` (`stream-json`, `PreToolUse`) & `Codex` (`app-server`) adapters, Git `WorktreeIsolation` (`IsolationPrepare`, `ObligationUndo`, `ExitProof` inspect-before-reclaim, digest-approved `argv` scripts, `resource_leases`) & `GitCheckpoint` (private `GIT_INDEX_FILE`, per-file CAS, `merge-tree`), `ForkThread`/`MergeBack` + 3-tier cache-aware compaction + zero-LLM `HandoffPackV1`, `ExtensionHost` + Reducer Workflows, `orch.schedule` (cron/heartbeat/triggers), `orch.workgraph` (living spec DAGs), `zonda_ui` subagent & attention drawer + `tools/desk` screenshot verification. |
| **M6: Multi-Agent Patterns & SSH Federation** | `pkg/orch_candidates`, `pkg/orch_panels`, `pkg/orch_teams`, `pkg/orch_landing`, `pkg/orch_remote` | Best-of-N `orch.candidates` (plus Zonda `ProjectStore.preview` Spotlight), bounded `orch.panels` (Advisor/Committee), `orch.teams` (lateral authority intersection, hop caps, taint), `orch.landing` (scope claims, `merge-tree` conflict preflight, resumable landing queue, Zonda semantic rebase), and **SSH-first `orch.remote`** (I-13 single-home federation, pinned peer keys, receipt lookup, owed stops). |
| **M7: Companion Devices & Mobile Attention Inbox** | `pkg/orch_remote`, `apps/zondad` | `client_devices` pairing, scoped device tokens, remote human approvals (`HumanAuthority`), shared `MarkSeen` / `FleetAttention` stream with push-friendly 2 s debounce. |
| **M8: Audited E2E Relay & Live-Handoff Evaluation** | `pkg/orch_remote`, `pkg/orch_telemetry` | Optional audited E2E relay (zero plaintext exposure to relay), OpenTelemetry exporter (`orch.telemetry`), and evaluation of deferred Live Thread Handoff (`threads.migrated_to_environment_id`). |

---

## Appendix A: Architectural Decisions (Round 1 Review Verdicts — Updated for V3)

All five architectural trade-offs raised in Round 1 have been resolved and integrated throughout Sections 2–11 (with **#3 explicitly revised in V3** based on R24's verified Blood `0.0.25` VM probe):

1. **Zero SQLite Triggers vs Explicit Maintenance in Single-Writer TX — ACCEPTED:** Zero triggers remain in Migration v1 (preserving full `ALTER TABLE` support in `bsqlite`). All projection writes (`threads.work_state`, `latest_turn_ordinal`, `effect_runnable_heads`, `attention_items`, `budget_scopes`, `thread_holds`, `thread_history_members`, `thread_search_docs`/`thread_search_fts`) are consolidated into `orch.store.projections` inside `StoreWriter`, and a mandatory **rebuild-and-compare** invariant test (§10.4) verifies zero drift.
2. **UTF-8 Byte Offsets vs Legacy UTF-16 Delta Offsets — ACCEPTED:** Native Blood streaming uses UTF-8 byte offsets aligned on `str.floor_char_boundary`, explicitly negotiated via `StreamFrame.Handshake { offset_encoding: OffsetEncoding.Utf8Bytes }` (§5.6). Translation to UTF-16 code units happens exclusively in an optional wire-edge bridge if a legacy JS/Electron client ever connects.
3. **`orch.runtime` Transitive Capability Surface (`StorePort`) — REVISED IN V3: ACCEPTED Narrow `StorePort` (DEF-02 / R24 P1):** Round 1 originally rejected `StorePort` assuming `bsqlite` could run inside `blood test --engine vm`. Verified compiler/runtime probes in R24 proved **`bsqlite` cannot execute under `--engine vm`**! Therefore V3 adopts a **narrow `shareable service StorePort { write(WriteReq), read(StoreReadReq) }`** (§4.4) reusing the exact closed `WriteReq`/`StoreReadReq`/`StoreReadResp` DTOs (zero mirrored repository traits!), letting L2 `--engine vm --seeds 64` tests run deterministically over `StorePort.Model` while **`verify.compare`** proves equivalence against `StorePort.Live` (`bsqlite`) natively (§10.1).
4. **Writer Subagent Concurrency in Zonda — ACCEPTED for M4 (Extended with Semantic Rebase in M6):** Direct `zonda.writer` mutations serialize through Zonda's `Edits` queue; parallel editing uses staged `proto::Transaction` proposals carrying an explicit `base_revision: u64` refused (`Conflict`) when stale (§11.5), plus zero-worktree `ProjectStore.preview` Spotlight candidates and Zonda semantic rebase in M6. No CRDT.
5. **Single-Owner Actor for Linear `AcpSession` — ACCEPTED WITH CHANGES (B2, B9):** Session actors are owned inside a Scope 2 `SessionSupervisor` task receiving `SpawnSession { req, reply }` and transferring linear per-session state over a scope-lived `ActorStart` handoff channel (B2). Each actor maintains single ownership of linear `AcpSession`, uses an out-of-band `AcpPrioritySlot { close: bool, interrupt_turn: Option<ProviderTurnId> }` where `close` always beats `interrupt_turn` and mismatched `turn_id`s are ignored (B9), wakes idle sessions via 20 ms `recv_timeout` slices + `Sink.close`, polls active turns in 20 ms slices via `AcpSession.next_item_within` (never `next_event_within`, P2-14), and integrates cancellation via nested scopes + typed `EffectRace` (compiler-verified in `b2-proto/`).

---

## Appendix B: Critique Round 1 Resolution Log

> *Historical Log Note (`F-18`):* This appendix preserves the verbatim Round 1 V2 critique resolution record. Rows later superseded by V3 fixes (e.g., `P1-6` / `P1-11` / `App A #3` → `DEF-02`, `@budget` on prod fns → `DEF-03`, `AcknowledgeWaitTask` → `DEF-18`) are superseded by **Appendix D** and **Appendix E**.

Every finding from `critique-round-1.md` (4 P0, 27 P1, 21 P2, and 5 Appendix A verdicts — 57 items total) was independently verified against Blood `0.0.25` (`427981f4`), `pkg/vendor/bsqlite`, `pkg/vendor/schedule`, Zonda (`pkg/doc/load.blood`, `pkg/acp/client.blood`, `apps/zondad/chats/keeper.blood`), and T3 Code (`92081c37`).

| ID | Status | Spec Section(s) | Summary of Change (with verified evidence) |
|---|---|---|---|
| **P0-1** | Fixed | §4.1, §4.2, §4.3, §4.4, §10.4, App A | Verified `bsqlite/fts5/fts5.blood:717` rejects `UNINDEXED` with `Error.Unsupported` and contentless FTS5 stores no column text. Added `thread_search_docs (doc_id INTEGER PRIMARY KEY, thread_id TEXT NOT NULL UNIQUE)` and removed `UNINDEXED` from `thread_search_fts`; FTS `rowid = doc_id`, joined back on query. |
| **P0-2** | Fixed | §1, §2.3, §4.4, §4.6, §5.1, §5.7, §6.4 | Verified `std/sync/wait_flag.blood` has sticky non-resettable bits that beat cancellation/timeout. Replaced repeatable lane and `DueHint` wakes with cap-1 `std.sync.Channel<()>` (`try_send` ignoring `.Full`, `recv`/`recv_timeout`); kept `WaitFlag` strictly for true one-shots (lock waiter, `mode: "wait"`, per-epoch reader pause). |
| **P0-3** | Fixed | §1, §3.2, §3.3, §4.2, §4.3, §4.4, §5.4, §7.3, §8.1, §10.3 | Verified `T3/EffectOutbox.ts:865-866` cancels both `pending` and `running` process-bound effects and `ProviderRuntimeRecoveryService.ts:568-605,760` holds unaccepted/crashed user prompts with `queue_held = 1` and caps resends (`MAX_RESENDS = 3`). Added `prompt_dispatched_at` (`synchronous = FULL` barrier before provider write), `queue_held`, `restart_resend_count`, and stop checks; excluded `queue_held = 1` from queue drain. |
| **P0-4** | Fixed | §2.3, §2.4, §5.1, §5.4, §5.8, §7.3, §10.1, §10.3 | Verified `std/tasks.blood:1467,1512-1520` and `guide/concurrency.md` (`Channel`/`sleep`/`WaitFlag` watch calling scope; cancelled scope returns `ChannelClosed`). Replaced flat scope with 4 nested scopes (StoreWriter → Batcher → Lanes → Pollers), cancel-poller-only + inside-out channel close/join shutdown, per-effect `race { execute(), src.token().wait() }`, `defer` finalizers, and native `PoolTasks` drain tests. |
| **P1-1** | Fixed | §1, §7.2, §10.4 | Verified `T3/ProviderSessionTransitionPolicy.ts:29-85`. Rewrote `decide_provider_session_transition` to check `target_available` and continuation compatibility first, evaluate every changed dimension independently (model, instance, runtime mode, workspace, interaction mode), allow same-continuation cross-account `RestartAndResume`, and return max severity (`Reject > Handoff > Restart > SwitchModel > Reuse`), with table-driven tests. |
| **P1-2** | Fixed | §1, §5.3 | Verified `T3/EffectWorker.ts:1159-1261` and `EffectOutbox.ts:194`. Renamed lane table columns to `soft_slots`, `hard_in_flight_cap`, `soft_slot_release_after` (not a retry timeout), moved `ProviderTurnSteer` to `Turns`, reserved >= 2 `Control` slots for interrupts, and wired `Turns` filter to `DelegateLaunchAdmission.quota_blocks`. |
| **P1-3** | Fixed | §1, §4.4, §6.2, §6.7, §10.3 | Verified `T3/Orchestrator.ts:20610-20625`. Reordered under-lock execution so `command_receipts` lookup (and replay) runs **first**, then mode/ceiling/fan-out/stop gates, then receipt reservation. |
| **P1-4** | Fixed | §3.3, §4.4, §5.4, §8.3, §10.3 | Verified `T3/Orchestrator.ts:21470` (`reactAfterFailedCapture`) and `EffectWorker.ts:78,161,186,1097` (`failStartingRun`). Added complete 18-effect atomic terminal-failure settlement table committed in the same TX as `status = 'failed'`. |
| **P1-5** | Fixed | §3.1, §7.1, §7.2, §9.5 | Verified `std/copy.blood:1-8` and `std/map/secure.blood:60,158`. Dropped `Copy` on `ProviderCapabilities`; replaced `SessionTransitionDecision.Reject { reason: str }` with closed `Copy` `TransitionRejectReason`; specified explicit `std.Json` impl for open `DriverKind`/`TurnItemKind` enums and `impl std.SipHash` for all ID newtypes. |
| **P1-6** | Fixed | §2.2, §10.1 | Verified `std/test/memfs.blood:133`, `std/tasks.blood:1929`, `std/sim/env.blood:342`, `guide/concurrency.md`. Replaced nonexistent names with `std.sys.MemFs()`, `std.tasks.SimClock` (and `std.sim.SimClockStore` + `ClockCtrl`), stated seeded tests run only under `--engine vm`, and added mandatory native `PoolTasks` suite. |
| **P1-7** | Fixed | §2.1, §6.8, §7.1, §8.3, §11.1 | Specified closed-enum `ProviderMux` (`AdapterKind`), `IsolationMux`, and `CheckpointMux` layers dispatching by `ProviderInstanceId`/`SessionHandleId` (or kind tag), composed at the host root so multiple providers run live together without `dyn`. |
| **P1-8** | Fixed | §4.1, §4.2, §4.3, §5.3, §10.3, §10.4 | Verified `bsqlite/query/index/access.blood:257`, `query/exec.blood:828`, and `bsqlite/README.md:48` (partial index doesn't trim; correlated `NOT EXISTS` unsupported). Added `effect_runnable_heads` with non-partial covering index (`all_stripped = true`), querying `deleted_thread_cleanup = 0` before `1`, selecting IDs only and loading payloads by PK; added 50k pending blocked-head budget test. |
| **P1-9** | Fixed | §1, §4.2, §4.3, §5.3 | Verified `T3/EffectOutbox.ts:537`. Updated runnable-head computation and `can_bypass` to check **all** `status = 'running'` rows on the thread (regardless of `seq_order`) plus all earlier `status = 'pending'` rows, preventing steers/captures from racing running interrupts/rollbacks. |
| **P1-10** | Fixed | §4.4 | Verified `bsqlite/write/upsert.blood:243,288`. Replaced bare `ON CONFLICT DO NOTHING` with exact partial-index conflict target `ON CONFLICT(dedupe_key) WHERE dedupe_key IS NOT NULL AND status IN ('pending', 'running') DO NOTHING` so other conflicts fail the TX. |
| **P1-11** | Fixed | §4.6, §10.1 | Verified `bsqlite/memory.blood:41-70` (each `:memory:` handle is private). Routed `:memory:` reads through `StoreWriter` (`WriteReq.ReadOnWriter`) and added a separate file-backed host-`Fs` WAL/reader-pool suite; flagged WAL over `MemFs` as unverified and not relied upon. |
| **P1-12** | Fixed | §4.4, §4.6, §10.3 | Verified `bsqlite/README.md:38`, `database.blood:222` (`is_poisoned`), `T3/EffectWorker.ts:840-846`. Added ambiguous-`COMMIT`/poisoned-pager protocol (no publish, close & reopen, check receipt by `command_id`, rebuild from `last_sequence`) plus `Busy`/`Full` settlement retry loop and fault test. |
| **P1-13** | Fixed | §2.1, §2.2, §4.1, §4.6, §5.5, §8.1, §11.1 | Verified `bsqlite/database.blood:27,68`, `schedule/schedule.blood:406-489`, `schedule/budget.blood:25-100`. Fixed `std.crypto.SipKey.random()` (host-injected), `Database.open_with_key` / `open_writer_with_key`, `schedule.exponential(base_ns).capped(...)?.jittered(Jitter.Full)?.with_recurs(...)` (no `factor:`, no `|>`), and `RetryBudget.new(capacity, reward)` with `try_spend`/`record_success`. |
| **P1-14** | Fixed | §3.3, §8.1, §10.3 | Added complete active-attempt recovery state matrix (`Starting | Running` × `None | NotDispatched | DispatchedNotAccepted | Accepted`) judged strictly on `runs.active_attempt_id`, mandatory post-recovery zero-wedged-runs assertion, and crash-twice-during-recovery fault test. |
| **P1-15** | Fixed | §3.2, §3.3, §4.2, §4.3, §8.1, §8.2, §10.3 | Verified `T3/ProviderRuntimeRecoveryService.ts:767+`. Changed usage-limit handling to end the limited run cleanly, store `threads.usage_limit_resume_at`, enqueue a linked continuation run (`usage_limit_continuation_of_run_id`) when due, and skip immediate resumption on restart when `usage_limit_resume_at > now_ms`. |
| **P1-16** | Fixed | §5.3, §6.7, §9.1, §10.4 | Verified `T3/DelegateLaunches.ts:30-32`. Raised default caps to `32/parent` and `64/root` (aligned with 30-way fan-out tests, configurable) and added per-account `DelegateLaunchAdmission` (`Healthy | Probing | Recovering`, 30 s observation, 24-launch recovery window, 2 s backoff, soft-slot release). |
| **P1-17** | Fixed | §6.4, §8.1, §10.3 | Verified `T3/Orchestrator.ts:18606-18609`. Added Startup Gate Step 1b upgrading all undelivered `SettledOnly` delegated tasks to `Always` before outbox lanes open, plus crash-during-wait fault test. |
| **P1-18** | Fixed | §1, §3.2, §3.3, §6.3 | Verified `T3/Orchestrator.ts:18622,18666,19634`. Specified exact 3 cohort claim rules (no delivery → new gen; queued delivery → append under same gen; in-flight → remain `Pending`) plus `Claimed → Pending` recovery on wake failure/interrupt/unread steer with `MAX_COHORT_WAKE_RETRIES = 3`. |
| **P1-19** | Fixed | §1, §3.3, §6.4, §10.3 | Verified `subagentProjection.ts:423-497`. Ported T3's `workState` derivation (non-held queued runs & held user runs count as `Working`; children with `Pending`/`Claimed` delivery keep `WaitingForChildren`; `ResultAvailable` means own + descendant work done), gated task completion on child `ResultAvailable`, and added depth-3 async chain test. |
| **P1-20** | Fixed | §3.2, §4.2, §6.1, §6.7, §10.3 | Added durable `threads.stop_requested` set atomically across descendants in cascade TX, under-lock ancestor stop check refusing `DelegateTask`, rescanning `DelegatedTasksStop` loop, and stop-while-spawning fault test. |
| **P1-21** | Fixed | §3.3, §6.1, §6.7, §6.9, §9.1 | Verified `toolkits/thread/tools.ts:166` and `DelegatedTaskQuestionReactor.ts:132,193`. Added `CoreToolId.PendingRequest` (`list | read | respond`) strictly for `UserQuestion` on caller/descendants, restricted escalation to `UserQuestion` only, and enforced `Principal.Human`-only approval via `AuthContext`. |
| **P1-22** | Fixed | §1, §3.2, §4.4, §6.7, §9.1, §11.1 | Verified `T3/DispatchModeLimit.ts:26-29`. Added server-verified `AuthContext` (`Principal.Human | Agent | System`) passed to `CommitCommand(caller, cmd)`, removed `max_runtime_mode` and agent-supplied `parent_thread_id`/`parent_run_id` from wire commands, and split out smaller `AgentCommand` enum. |
| **P1-23** | Fixed | §3.1, §3.2, §4.2, §8.1, §9.3, §10.4 | Moved plaintext `SecretRequest` delivery off SQLite into an in-memory `SecretDeliveryChannel` + `SecretVault` (`SecretHandleId`), persisting only opaque handle metadata in `answer_json`/outbox and expiring pending secret requests on restart. |
| **P1-24** | Fixed | §5.6, §9.3, §10.4 | Replaced stateless buffer redaction with per-stream stateful `StreamRedactor` holding back `max_secret_len - 1` trailing bytes across chunks, auto-registering raw/base64/URL-safe-base64/percent-encoded forms, documenting the 6-byte minimum and audit warning. |
| **P1-25** | Fixed | §7.3, §9.5, §11.1 | Verified `pkg/doc/load.blood:129` (`zonda.doc` cannot be imported by `orch.*`, takes 1 child name, returns `.None` on missing files, TOCTOU-raceable). Replaced with host/extension descriptor-relative `ConfinedFs` (`DirFd` `O_DIRECTORY | O_NOFOLLOW`, `openat(O_NOFOLLOW)`, nearest-existing-ancestor creation for new files, matching `std/sys/fs/tree.blood`). |
| **P1-26** | Fixed | §2.1, §6.9, §11.1 | Narrowed `CoreToolId` strictly to the 8 orchestration/discovery tools (removing `ThreadRead`, `ThreadList`, `ScheduleTask`, `RequestSecret`) and added pluggable `shareable service HostTools` routed through the exact same `AuthContext` and visibility gate. |
| **P1-27** | Fixed | §3.1, §4.4, §4.5, §5.3, §5.6, §6.5, §6.8, §7.1, §7.3, §8.3 | Defined all 15 previously undefined public contract types: `WriteReq` (closed enum with preconditions & replies), `ThreadTreeSnapshot`, `DeletionPlan`, `EffectHead`, `StreamFrame`, `SchemaViolation`, `IsolationError`, `SessionHandleId`, `OpenSessionReq`, `StartTurnReq`, `SteerTurnReq`, `CompactionCutPoint`, `RuntimeRequestOpenPayload`, `AcpActorCmd` (+ `PriorityAcpSignal`), and `CheckpointError`. |
| **P2-1** | Fixed | §3.2, §4.2, §6.1, §6.6 | Verified `T3/QueuedRunOrder.ts:46-73` and `Orchestrator.ts:12560`. Dropped `UNIQUE` on `delegated_tasks.child_thread_id` in favor of `runs.delegated_task_id` + `reuse_child_thread_id` for tracked follow-up tasks, and added `MoveQueuedRun` + `move_queued_run_position`. |
| **P2-2** | Fixed | §3.2, §3.3, §4.2, §8.1 | Verified `T3/ProviderRuntimeRecoveryService.ts:376,830`. Added `runtime_requests.response_mode` (`live | message | not_resumable`); startup expires `Approval`/`Elicitation`/`SecretRequest` but keeps `UserQuestion` answerable as `message` delivered as next turn input. |
| **P2-3** | Fixed | §1, §2.3, §2.4, §4.4, §5.1, §7.1, §7.3 | Verified `guide/concurrency.md`. Corrected all `Channel`, `Sink`, `Receiver`, `Shared`, `Mutex`, `WaitFlag`, `Atomic` references to `std.sync.*`, keeping `Task`/`scope`/`race`/`CancelToken`/`CancelSource`/`SimClock` in `std.tasks.*`. |
| **P2-4** | Fixed | §2.1, §3.1, §3.2, §11.6 | Verified `std/patch/field_patch.blood` and `std/json/patch.blood`. Removed custom `Presence<T>` and broken `apply_presence`; adopted Blood's `std.FieldPatch<T>` (`Unchanged | Clear | Set`, `.apply`, built-in JSON support). |
| **P2-5** | Fixed | §3.1 | Made ID `raw: str` fields `priv`, added validating `parse` + `as_str`, and specified transparent bare-string JSON encoding with validating decode via `parse`. |
| **P2-6** | Fixed | §4.1, §4.6, §11.2 | Verified `bsqlite/storage/wal_write/checkpoint.blood:541` and `session/pragma.blood:76`. Set `PRAGMA wal_autocheckpoint = 0` explicitly and unified WAL checkpoints to one policy (`PASSIVE` every 256 commits / >= 4,096 frames / 30 s idle; `FULL` + `TRUNCATE` backstop at >= 65,536 frames). |
| **P2-7** | Fixed | §4.1, §4.4, §4.6, §7.3 | Verified `bsqlite/README.md:50` and `session/pragma.blood:145-147`. Documented `synchronous = NORMAL` OS/power-loss rollback window and upgraded `RecordPromptDispatched` barrier commits to `PRAGMA synchronous = FULL`. |
| **P2-8** | Fixed | §4.2, §10.4 | Added explicit `REFERENCES` foreign keys across `threads`, `runs`, `provider_threads`, `provider_turn_attempts`, `turn_items`, `turn_item_chunks`, `delegated_tasks`, `runtime_requests`, `effect_runnable_heads`, `context_handoffs`, `checkpoints`, `pending_settle_scripts`, and `thread_search_docs` to match `PRAGMA foreign_keys = ON`. |
| **P2-9** | Fixed | §4.2, §5.6, §10.4 | Removed `WITHOUT ROWID` from wide-row tables (`threads`, `runs`, `turn_items`, `delegated_tasks`, `runtime_requests`, `context_handoffs`) and added append-only `turn_item_chunks` compacted into `turn_items.text_body` on item finish. |
| **P2-10** | Fixed | §3.1, §4.2 | Added explicit Closed vs Open persisted-enum table and removed SQL `CHECK` constraints from open columns (`driver_kind`, `turn_items.kind/status`, `effect_outbox.kind`, `checkpoints.provider_kind`, `event_type`) while keeping `CHECK` on closed enums. |
| **P2-11** | Fixed | §5.3, §5.4 | Verified `T3/EffectOutbox.ts:932-940`. Added undecodable/unknown effect row rule: claimed on `Housekeeping` (if unknown kind) or lane, immediately marked `failed` (`last_error = 'undecodable_effect_row'`), running P1-4 atomic settlement if `run_id` is set. |
| **P2-12** | Fixed | §5.7 | Verified `T3/EffectOutbox.ts:591`. Added wall-vs-monotonic mismatch detection in `DueHintScheduler` (`RescheduleAfterClockSetback`) clamping delayed `available_at` to `now_ms + MAX_BACKOFF_MS` after backward clock jumps. |
| **P2-13** | Fixed | §1, §4.4, §5.6 | Removed redundant `publish_lane` lock: single-owner `StoreWriter` already commits in exact `sequence` order and performs non-blocking post-commit `try_send` publish/wake directly. |
| **P2-14** | Fixed | §7.3, §11.2, App A | Verified `pkg/acp/client.blood:813-845` (`next_event_within` auto-declines permissions). Specified 20 ms `AcpSession.next_item_within` slices paired with an out-of-band priority `Interrupt`/`Close` slot checked before every slice. |
| **P2-15** | Fixed | §3.2, §4.2, §4.4, §4.5, §6.2, §10.3 | Verified `MCP.ts:4702` and `T3/ProjectionMaintenance.ts:840`. Added `command_receipts.payload_hash` returning `Conflict` on mismatch, specified lifetime-of-thread receipt retention, and documented missing `client_request_id` gives zero retry safety. |
| **P2-16** | Fixed | §3.2, §6.8, §8.3, §11.1, §11.5 | Removed `"zonda_workspace_lock"`, `"zonda_snapshot"`, and `"t3-removing"` from `orch.*`; replaced free-form strings with `IsolationKind` and `CheckpointProviderKind` (`... | Host { name }`) validated at command time; renamed marker to `orch-removing`. |
| **P2-17** | Fixed | §2.1, §2.2, §4.1, §4.4, §6.8, §6.9 | Verified Blood `427981f4` ships `pkg/mcp` (`caps: []`), `pkg/jsonrpc` (`caps: []`), read-only `pkg/git`, and `bsqlite` ships `returning_params` (`database.blood:464`) + `transaction_immediate` (`:519`). Adopted `returning_params`/`transaction_immediate`, vendored `mcp`/`jsonrpc` beneath `orch.mcp`, and adopted read-only `pkg/git` (documenting why mutating worktree/ref ops keep `.Process` Git CLI). |
| **P2-18** | Fixed | §3.2, §6.8, §9.4, §10.4 | Applied `@std.Json(deny_unknown_fields)` recursively to all types reachable from `Command`, `AgentCommand`, and MCP args (`ModelSelection`, `ExecutionModes`, `IsolationKind`, `IsolationSpec`, etc.) with one test per reachable type. |
| **P2-19** | Fixed | §9.2, §11.4 | Bound MCP session token lifetime to live run with automatic 15-min sliding renewal (revoked immediately on run end) and `-30 s` negative wall-clock skew tolerance. |
| **P2-20** | Fixed | §6.5, §10.4 | Specified fail-closed `validate_schema_definition` at task/message creation time rejecting unsupported Draft 2020-12 keywords (`pattern`, `format`, `if`/`then`/`else`, etc.) with `InvalidInput` naming keyword and path. |
| **P2-21** | Fixed | §1, §3.2, §6.4, §11.4 | Unified 4-state `WorkState` (`Idle | Working | WaitingForChildren | ResultAvailable`) across I-8, §3.2, and §6.4; updated stale Zonda refs to verified symbols/lines (`pkg/acp/client.blood` `session_new` L502–508/L505; `apps/zondad/chats/keeper.blood` `ChatDesk.open_session` L158). |
| **AppA-1** | Fixed | §2.1, §4.1, §10.4, App A | Accepted zero triggers: consolidated all projection writes in `orch.store.projections`, fixed P0-1 first, and added mandatory rebuild-and-compare test. |
| **AppA-2** | Fixed | §5.6, §11.2, App A | Accepted UTF-8 byte offsets: added explicit `StreamFrame.Handshake { offset_encoding: Utf8Bytes }`, keeping UTF-16 translation exclusively in an optional edge bridge. |
| **AppA-3** | Fixed | §2.1, §2.2, App A | Rejected `StorePort`: `orch.runtime` depends directly on `orch.store` (layers already virtualize `Fs`/`Clock`/`Random`/`Tasks`). |
| **AppA-4** | Fixed | §11.5, §11.6, App A | Accepted M4 Zonda writer concurrency model: `Edits` serialization plus staged `proto::Transaction` proposals carrying explicit `base_revision: u64` refused when stale (no CRDT). |
| **AppA-5** | Fixed | §7.3, §11.2, App A | Accepted single-owner ACP actor with changes: out-of-band priority `Interrupt`/`Close` slot, 20 ms `next_item_within` slices (P2-14), and nested-scope + `race` cancellation (P0-4). |

---

## Appendix C: Critique Round 2 Resolution Log & Prototype Verification

> *Historical Log Note (`F-18`):* This appendix preserves the verbatim Round 2 V2 critique and `b2-proto/` verification record. Rows superseded in V3 (`B4` `AcknowledgeWaitTask` → `AcknowledgeTask`, `B7` `stop_epoch` → global `stop_seq`, `P2-11` `@budget` moved to test wrappers) are superseded by **Appendix D** and **Appendix E**.

Every finding from `critique-round-2.md` (10 blockers `B1`–`B10`, 6 partial Round-1 P2s, and 12 Section 6 P2s — 28 items total) has been resolved in this revision, backed by a compiling and test-passing Blood `0.0.25` prototype (`b2-proto/`) and stock SQLite 3 DDL + `EXPLAIN QUERY PLAN` validation.

### C.1 Compiling Blood `0.0.25` Prototype (`b2-proto/`) Verification

All 5 concurrency/ownership shapes (`B2` + `B9`) were implemented and verified against the pinned Blood `0.0.25` toolchain (`tools/blood`, commit `427981f4`) at `/home/batman/.t3/userdata/providers/antigravity/ac0a3dfd6dddb20962cecff6ee5fe65e19d3923be20e52c5ab52ff877f7e4c32/antigravity-acp/brain/fe7744d7-45ae-49ac-a7db-f97aca93af9d/scratch/orchestrator-v2/b2-proto/`:
1. `InFlightEffects` holding linear `std.tasks.CancelSource` inside `std.SlotMap<std.tasks.CancelSource>` + `std.SecureMap<str, std.SlotMap.Key<std.tasks.CancelSource>>` with explicit `CancelSource.close(move src)` on every remove/replace/drain path and `Shared.release_mutex_with` on teardown.
2. Typed `enum EffectRace { Finished(EffectSettlement), Cancelled }` inside `race { ... }` using `CancelSource.share` + `worker_src.token().wait()` + `defer { CancelSource.close(move worker_src); ... }`.
3. `@inline OrchestratorRuntime.run(cfg) { rt => ... }` hosting nested Scopes 0–3, scope-owned channels borrowed (`Shareable`) into `fork`, `rt.shutdown(grace_ms)` signaling Scope 3 only (`CancelSource.cancel(rt.scope3_cancel)`), and inside-out `defer` channel-close drain on both normal return and `?` error exits.
4. Scope 2 `SessionSupervisor` task owning its own `scope` + scope-lived `ActorStart` handoff channel, receiving `SpawnSession { req, reply }`, and draining all spawned actor tasks via `std.Vec.drain_with`.
5. Idle + active ACP actor using `AcpPrioritySlot { close: bool, interrupt_turn: Option<str> }` + 20 ms `recv_timeout` slices, proving `Close` wakes 30 idle sessions immediately, always beats `InterruptTurn`, and ignores mismatched `turn_id`s.

```bash
# Exact passing commands (BLOOD_DB placed outside the b2-proto checkout as required by Blood 0.0.25):
BASE="/home/batman/.t3/userdata/providers/antigravity/ac0a3dfd6dddb20962cecff6ee5fe65e19d3923be20e52c5ab52ff877f7e4c32/antigravity-acp/brain/fe7744d7-45ae-49ac-a7db-f97aca93af9d/scratch/orchestrator-v2"
cd "$BASE/b2-proto" && BLOOD_DB="$BASE/b2-proto.blood-db" /home/batman/Documents/nicolasLuduena/zonda/tools/heavy /home/batman/Documents/nicolasLuduena/zonda/tools/blood check .
# Output (exit 0):
# ok: check

cd "$BASE/b2-proto" && BLOOD_DB="$BASE/b2-proto.blood-db" /home/batman/Documents/nicolasLuduena/zonda/tools/heavy /home/batman/Documents/nicolasLuduena/zonda/tools/blood test .
# Output (exit 0):
# ok listed=0 picked=2 executed=2 passed=2 failed=0 skipped=0 refused=0
```

### C.2 Complete Item-by-Item Resolution Table (28 Items)

| ID | Severity | Spec Section(s) | Resolution Summary |
|---|---|---|---|
| **B1** | **P0** | §3.3, §5.4, §8.1, §10.3 | Step 2 cancels all unsettled `Turns` effects of `run_id` in the same TX before applying any row; `ProviderRuntimeContinue` sets `dedupe_key = "continue:" + run_id`; Row 2 never uses `ProviderTurnRestart` if ANY earlier attempt of `run_id` has `prompt_dispatched_at IS NOT NULL` (falls through to accepted or unknown-outcome row); execution guards `status == Starting && queue_held == 0 && attempt matches`; two-way post-recovery assertion checks `1` unsettled start/restart/continue per `starting` run and `0` for all other runs; Crash Twice test covers all 3 paths. |
| **B2** | **P0** | §2.3, §2.4, §5.1, §5.4, §5.8, §7.3, §10.1, App A | Replaced all runtime/registry/supervisor/test shapes with compiler-verified `b2-proto/src/main.blood` patterns: `SlotMap<CancelSource>` + `SecureMap` with explicit `CancelSource.close`, typed `EffectRace` inside `race`, `@inline OrchestratorRuntime.run(cfg) { rt => ... }` with Scopes 0–3 + signal-only `rt.shutdown` + inside-out `defer` drain, and Scope 2 `SessionSupervisor` + `ActorStart` handoff channel. |
| **B3** | **P1** | §7.2, §10.4 | `decide_provider_session_transition` returns `CreateWithHandoff` after availability + continuation checks when `!live_session_exists && !has_strong_native_ref`; arms (a), (c), (d) map supported-without-strong-ref to `CreateWithHandoff`; ONLY `SelectionTransitionSupport.Unsupported` maps to `Reject`. Added table test rows. |
| **B4** | **P1** | §4.4, §6.4, §10.3 | Added `WriteReq.AcknowledgeWaitTask` committing `Pending → Acknowledged` with generation check before inline `mode: "wait"` return (losing race to cohort claim returns result without touching claim). Added nested inline-wait test. |
| **B5** | **P1** | §6.3, §6.4, §6.7, §10.3 | Stop TX transitions `Pending` and `Claimed` tasks of stopped cohorts to `Disposed` (except explicitly kept open); children settling later into stopped cohorts go straight to `Disposed`. Added depth-3 cancel-middle test. |
| **B6** | **P1** | §3.3, §4.4, §6.4, §8.2, §10.3 | `workState` returns `WorkState.Working` while `threads.usage_limit_resume_at IS NOT NULL`; `DispatchDueUsageLimit` atomically clears it and inserts the linked unheld continuation run with zero gap. Added parked-child tests under both `wait` and `async`. |
| **B7** | **P1** | §3.2, §4.2, §4.4, §6.7, §8.2, §10.3 | Added `threads.stop_epoch` and `runs.created_at_stop_epoch`; accepting `SubmitMessage`, follow-up `DelegateTask { reuse_child_thread_id }`, or `ReleaseHeldRun` clears `stop_requested = 0` when no ancestor stop is active; `DelegatedTasksStop` ignores runs with `created_at_stop_epoch > target_stop_epoch`. Added reuse-after-cancel test. |
| **B8** | **P1** | §3.2, §3.3, §4.2, §4.3, §4.4, §5.3, §10.3 | Promoted `admission_class` (`interrupt`, `foreground`, `delegate`, `other`), `provider_instance_id`, and `model` onto `effect_outbox` and `effect_runnable_heads`; indexed `(lane, admission_class, deleted_thread_cleanup, available_at, priority DESC, seq_order)`; claimed per class in reserve order; added keyset-paged quota filtering (`<= 16` pages × `32` rows = `512` max). Added 100-row control-interrupt and provider-quota starvation tests. |
| **B9** | **P1** | §7.3, §10.3, App A | Replaced single-signal slot with `AcpPrioritySlot { close: bool, interrupt_turn: Option<ProviderTurnId> }` where `close` always wins and mismatched `turn_id` is ignored; idle actor waits in 20 ms `recv_timeout` slices + `Sink.close` wake. Verified 30-idle-sessions shutdown in `b2-proto/` and added spec test. |
| **B10** | **P1** | §3.2, §4.4, §5.1, §5.3, §7.2, §9.3, §9.5 | Defined all 18 missing public contract types (`StoreError`, `ProviderBatchUnit`, `ProviderBatchUnitResult`, `QuotaFilter`, `EffectSettlement`, `SettleEffectResult`, `StartupRecoveryReport`, `MaintenanceOp`, `MaintenanceResult`, `StoreReadReq`, `StoreReadResp`, `ProviderInstanceConfig`, `OrchestratorConfig`, `DelegateLaunchAdmission`, `SecretVault`, `SecretDeliveryChannel`, `StreamRedactor`, `ConfinedFs`), completed all missing `WriteReq` / `ProviderBatchUnit` / `EffectSettlement` variants with preconditions, and defined `lower_agent_command(caller, cmd)`. |
| **P2-10** | P2 | §3.2 | Added `Unknown(str)` + explicit `std.Json` to both `TurnItemStatus` and `EffectKind` (`effect_is_process_bound` returns `false` for `Unknown`). |
| **P2-11** | P2 | §5.3, §5.4 | `EffectHead.kind: EffectKind` now holds `EffectKind.Unknown(str)`; `can_bypass(view EffectHead, view EffectHead)` conservatively returns `false` with `@budget(max_heap_allocs: 0)` without crashing head recomputation. |
| **P2-14** | P2 | §7.3, App A | Resolved by B9 (idle + active 20 ms slices + `AcpPrioritySlot`). |
| **P2-15** | P2 | §4.4, §6.2, §10.3 | Defined `payload_hash` over caller-supplied semantic fields ONLY, excluding freshly generated `task_id`/`child_thread_id`/`child_run_id`/`run_id` so retries with fresh IDs return `Duplicate` with original IDs instead of false `Conflict`. |
| **P2-17** | P2 | §2.1, §2.2, §6.8, §11.6 | Removed upstream `pkg/git` completely; `orch.extensions` uses pure-Blood `std.sys.Process` Git CLI exclusively (zero `.Env`, zero C FFI across all `orch.*` packages). |
| **P2-21** | P2 | §3.3, §10.4 | Fixed `OutcomeUnknown` contradiction (`Starting -> Queued (queue_held = 1)`, removed from `Running -> Failed`) and updated §10.4 30-way fan-out quiescence assertion from `Idle` to `WorkState.ResultAvailable`. |
| **S6-1** | P2 | §4.2, §4.4, §10.3 | Added per-`WriteReq` durable re-read table after ambiguous `COMMIT`/reopen, including `effect_outbox.claim_token` + `idx_effect_outbox_claim_token` so durable `ClaimEffects` rows are returned to the worker and never stranded in `running`. |
| **S6-2** | P2 | §7.1, §7.3, §10.3 | Stated explicitly that once `prompt_dispatched_at IS NOT NULL`, ONLY explicit `ProviderError.RefusedBeforePrompt` may retry; `TransportClosed` and `OutcomeUnknown` MUST NEVER retry. |
| **S6-3** | P2 | §3.2, §4.2, §4.4, §5.8, §8.1 | Added `runs.has_unclaimed_shutdown_resend` column (`INTEGER NOT NULL DEFAULT 0 CHECK (IN (0, 1))`) set by `RecordCleanShutdown` and cleared when claimed by recovery. |
| **S6-4** | P2 | §2.1, §7.3, §9.5 | Placed `ConfinedFs` strictly at the host / opt-in `orch.confined_fs` boundary declaring `caps: [.Fs, .Libc]` (keeping `orch.extensions` free of `.Libc`), and specified canonicalizing symlinked `workspace_root` ONCE before `O_DIRECTORY | O_NOFOLLOW` pinning. |
| **S6-5** | P2 | §9.3 | Defined `SecretDeliveryChannel.deposit_secret_answer(...) -> SecretHandleId` depositing into `SecretVault` and dispatching opaque `AnswerRuntimeRequest`, plus in-memory `SecretVault.take_once` inside `RuntimeRequestRespond`. |
| **S6-6** | P2 | §5.6, §9.3, §10.4 | Extended `StreamRedactor` coverage to `args_json`, `summary_json`, `RuntimeRequestOpened.payload_json`, `last_error`, and `failure_message`, and specified 3-byte-alignment base64 core registration (offsets 0, 1, 2 for `>= 9`-byte secrets). |
| **S6-7** | P2 | §4.4, §5.1, §6.8 | Passed `registered_isolation_kinds` and `registered_checkpoint_kinds` into `StoreWriter` via `OrchestratorConfig` as plain `orch.core` data (zero upward call from `orch.store` to `orch.runtime`). |
| **S6-8** | P2 | §5.3, §10.3, §10.4 | Bounded per-thread head recompute (`MAX_UNSETTLED_EFFECTS_PER_THREAD = 256` + O(1) blocked-thread append fast path) and specified `50,000` effects across `1,000` threads (`<= 50`/thread) on the 50k benchmark. |
| **S6-9** | P2 | §4.2, §4.4, §5.3, §8.1 | Specified threadless effects (`thread_id IS NULL`, e.g. `EventLogPrune`) insert directly into `effect_runnable_heads` on enqueue (`admission_class = 'other'`), delete directly by `effect_id` on claim/cancel/settle, and re-insert on retry. |
| **S6-10** | P2 | §3.3, §4.4, §5.1 | Added chained wakes on cap-1 lane `wake_ch` (worker claiming `k > 0` rows immediately re-signals `wake_ch.try_send(())`) and post-`SettleEffect` `woken_lanes` signaling for same-lane and cross-lane unblocks. |
| **S6-11** | P2 | §5.6, §10.4 | Reconciled 64-unit batch SQL budget vs rolling `SAVEPOINT`: 64 streaming deltas on `<= 4` runs coalesce pre-SQL into `<= 4` units (`<= 12` statements including `SAVEPOINT`/`RELEASE`); worst-case 64 distinct units stay `<= 3` statements/unit in `1` TX. |
| **S6-12** | P2 | §4.5, §10.4 | Specified exact FK-safe deletion order for `PruneSettledOutbox` (`effect_runnable_heads` BEFORE `effect_outbox`) and `PurgeDeletedThread` (children before parents, descendants bottom-up), verified under `PRAGMA foreign_keys = ON`. |

---

## Appendix D: Market Research Synthesis & Architectural Decision Register (V3 Revision)

The V3 Revision synthesizes findings from 25 competitive, distributed-systems, and Blood `0.0.25` compiler/runtime research dossiers (`r01`–`r25`) covering Orca, Paseo.sh, Herdr, Emdash, Paradev/Superset, OpenChamber, Intent, Conductor, Crystal, Vibe Kanban, 1Code, Gas Town/Beads, Claude Code Teams, Codex App, OpenHands, Devin, Roo/Cline, Cursor/Grok Build, Windsurf/Devin Desktop, Zed ACP, Temporal/Restate/DBOS, and verified Blood `0.0.25` + `bsqlite` probes.

### D.1 Verified V2 Spec & Blood `0.0.25` Defects Fixed in V3 (`DEF-01`..`DEF-21`)

| ID | Severity | Source(s) | Defect Fixed in V3 |
|---|---|---|---|
| **DEF-01** | **P0** | `r25` | `workState` checked `queue_held && user_authored` only, letting held delegated child runs (`user_authored = 0`) prematurely report `ResultAvailable`. Fixed via durable `thread_holds('held_run:<run_id>')` keeping `work_state = Working` for ANY held run (§4.2, §6.4, §8.1). |
| **DEF-02** | **P0** | `r24` P1 | §10.1 Profile A attempted to run `bsqlite` + `MemFs()` in `blood test --engine vm` (impossible in Blood `0.0.25`). Replaced with 4-Layer Verification (L1 `verify` + `assert_all_break`; L2 VM over `StorePort.Model` + `verify.compare`; L3 native `SimDisk` power-cut sweeps; L4 native `PoolTasks` + `BLOOD_RT_LOCKDEP=1` + `--tsan`, §4.4, §10.1, App A #3). |
| **DEF-03** | **P0** | `r23` | `@budget(max_heap_allocs: 0)` traps with exit 101 and skips `defer` on violation. Removed from ALL production functions (`can_bypass`, `decide_provider_session_transition`, `QueuedRunOrder`, `StreamRedactor`) and moved strictly to private test wrappers in `*_tests.blood` (§2.3, §5.3, §6.6, §7.2, §10.4). |
| **DEF-04** | **P1** | `r13`, `r25` | Native provider subagents had no durable projection and risked wedging `WaitingForChildren` across crashes. Added `native_child_runs` + `process_bound` `thread_holds('native:<attempt_id>')` cleared cleanly on startup recovery (§4.2, §6.4, §7.4, §8.1). |
| **DEF-05** | **P1** | `r24` P3/P5 | `synchronous = NORMAL` lost 25/32 committed writes on `SimDisk` power-cut sweeps, and `cache_size = -16384` caused 95.9 MB RSS. Made `synchronous = FULL` default for ALL durable commits (`NORMAL` strictly for `AppendTextDelta`), and set `-4096` writer / `-2048` reader caches (20.3 MB measured, `< 50 MB` CI gate; §4.1, §4.6, §5.6, §10.1). |
| **DEF-06** | **P1** | `r23` | `RedactionNeedle`/`StreamRedactor`/`OpenSessionReq` derived `Show` over plaintext secrets, `SecretVault` held `str`, `push_chunk` allocated per call, and `@std.Json(deny_unknown_fields)` is non-recursive in Blood `0.0.25`. Migrated to linear `std.crypto.Secret<Bytes>`, `std.Redacted<str>`, removed `Show`/`Eq` on secret types & `UntrustedText`, buffer-reusing `push_chunk(..., mut out: Bytes)`, and explicit `deny_unknown_fields` on every nested wire struct (§7.1, §9.3, §9.4). |
| **DEF-07** | **P1** | `r25` | Per-thread `stop_epoch` disagreed across parent/descendant depths during `DelegatedTasksStop` rescans. Added global monotonic `runs.created_at_stop_seq` stamped from event `sequence` (§4.2, §4.4, §6.7). |
| **DEF-08** | **P1** | `r25` | Unchecked `SubmitMessage` cleared human `stop_requested = 1` (allowing schedules/peers to override a human stop!). Restricted stop clearing strictly to `Principal.Human` or authorized parent follow-up (§4.4, §6.7). |
| **DEF-09** | **P1** | `r20` P2 | `RuntimeRequestRespond` blocked behind `ProviderTurnSteer` and crashed post-commit answers (`answer_delivery = 'recorded'`) were silently lost. Added Bypass 4 (`RuntimeRequestRespond` bypasses `ProviderTurnSteer`), `Control`/`Interrupt` lane class, and `answer_delivery` recovery (`recorded → undeliverable` preserving `status = 'answered'`, §5.3, §5.4, §8.1). |
| **DEF-10** | **P1** | `r21` P1 | Once-per-DB `event_log_id` failed to detect DB backup-restores. Replaced with append-only per-process `event_log_runs (ordinal, log_run_id, started_after)` and `StreamCursor { log_run_id, sequence }` + `decide_resume` (§4.2, §5.6, §8.1). |
| **DEF-11** | **P1** | `r22` P1 | V2 §8.4 resent `injected` handoffs into the same native session on crash, risking duplicate context injection. Replaced `context_handoffs` with `context_transfers` (`delivering → uncertain`) and SQL guard forbidding resend to the same `delivery_native_ref` (I-15, §4.2, §4.3, §8.4). |
| **DEF-12** | **P1** | `r22` §3.3 | `PurgeDeletedThread` could delete ancestor runs still referenced by a fork's unindexed `fork_run_ids_json`. Replaced with indexed `thread_history_members` + two-step `ThreadHistoryPage` and pin-skipping purge (§4.2, §4.5, §8.4). |
| **DEF-13** | **P1** | `r07`, `r10`, `r18` | V2 §8.3 checked only *currently active* sibling threads before file rollback, wiping edits from already-finished overlapping siblings. Added `span_start_seq`/`span_end_seq`/`overlapped_run_ids_json`, `UndoVerdict`, and per-file SHA-256 CAS restore (§4.2, §8.3). |
| **DEF-14** | **P1** | `r02`, `r05`, `r07`, `r16`, `r18` | Missing async `IsolationPrepare` effect and unsafe direct worktree deletion. Added `IsolationPrepare`, `obligations` saga ledger + linear `StepPermit` + stop-exempt `ObligationUndo`, and inspect-before-reclaim (refuse-on-dirty + human `risk_digest` confirmation) + linear `ExitProof` (§5.3, §5.4, §6.8). |
| **DEF-15** | **P1** | `r03`, `r16`, `r19` | Uncapped `DueHintScheduler` sleep missed laptop suspend/resume, and backward clock-setback collapsed wall schedules to 30 s. Capped sleep at `DUE_HINT_MAX_SLEEP_NS = 30 s`, added bidirectional drift detection, and scoped setback clamping strictly to retry-backoff `effect_outbox.available_at` (§5.7). |
| **DEF-16** | **P1** | `r16` P4 | Unspecified `attempt_count` increment timing (allowing infinite crash loops) and no triage commands for `failed` outbox rows. Incremented `attempt_count` at claim time (refunded on clean shutdown), added `crash_loop` terminal guard, `resolved_at`, and human-only `RedriveEffect`/`DismissEffect` (§4.2, §4.5, §5.4). |
| **DEF-17** | **P1** | `r03`, `r14`, `r25` | §2.1 vs §8.5 contradicted single SQLite writer, and workflow cache keys ignored prompt edits. Established I-16 own-DB extension seam and prompt-hashed version-pinned reducer `WorkflowDef`s (§2.1, §8.5). |
| **DEF-18** | **P1** | `r25` D8/D9/D13/D21 | Missing `ListThreads` read query, `AcknowledgeWaitTask` only accepting `Pending`, `WaitingForInput` unset on `OpenRuntimeRequest`, and `MessageTask` lowering. Fixed across `StoreReadReq`, `AcknowledgeTask`, `ProviderBatchUnit.OpenRuntimeRequest`, and `Command.MessageTask` (§3.2, §4.4, §6.4). |
| **DEF-19** | **P1** | `r24`, `r25` | Anonymous inline `CHECK` constraints in SQLite forced table rebuilds on future enum widening; FTS5 lacked `porter` tokenizer and `bm25` ranking. Named 100% of `CONSTRAINT ck_* CHECK (...)` constraints in v1 DDL and upgraded FTS5 (`porter unicode61`, `ORDER BY bm25(...)` on table name, §4.1, §4.2, §4.3). |
| **DEF-20** | **P2** | `r23` | `caps: []` manifest rule vs empty `needs` purity, `Channel.new(0)` unbounded trap, `for_n_*` 64-cap trap, and `schedule` `.capped` before `.jittered`. Documented and enforced across §2.2, §2.3, §5.1, §5.5. |
| **DEF-21** | **P1** | `r19`, `r25` C4 | Usage-limit auto-resume lacked chain cap and budget check; budgets were optional prose. Added `MAX_USAGE_LIMIT_CHAINS = 5`, mandatory hierarchical `budget_scopes` (80%/95%/100%, unknown-never-zero), and durable `automation_paused` kill-switch (I-14, §4.2, §8.2, §9.1). |

### D.2 Feature Architecture Matrix (Core vs Seam+Extension vs Deferred)

| Tier | Capabilities Accepted & Integrated | Primary Dossier Sources |
|---|---|---|
| **Core Kernel (`orch.core`, `orch.store`, `orch.runtime`, `orch.mcp`)** | Durable Attention/Triage projection (`attention_items`, 2 s debounce, shared `MarkSeen`, separate `FleetAttention` stream); Explicit completion (`report_outcome`, `EndedWithoutReport`, `ObservedByRuntime` `check_receipts`); 5 `CompletionWake` policies + 4k-token wake cap; Real `spawn_groups` joins (`All`/`Any`/`Quorum` + deadline + `start_after_group_id`); Durable model-free `wait_for` (`durable_waits` + `durable_signals`); Attributed `decision_gates`; Mandatory hierarchical `budget_scopes` + `automation_paused` kill-switch; Deterministic O(1) `ProgressGuard` + `ActivityProbe`; Fail-closed Policy Engine (`Deny > Ask > Allow`, `OnTimeout` no `Allow`, `approval_decisions`, explicit-ID batch approval, denial budget); Layered `CapabilityProfile` + `RoleSpec` + `DelegateProfile`; Linear `HumanAuthority`, `ClaimedRun->BarrierReceipt->DispatchedRun`, `NoLocks`/`ThreadHeld`, `StepPermit`, `ExitProof`; `FollowUpIntent` steering + `QueueFull` refusal; Native Subagent Governance (`Disabled\|ObserveOnly\|Bounded`); Native Claude/Codex adapters + 5-step ACP upgrade (Step A first, `fs/*` dropped); Durable Workspace Lifecycle (`IsolationPrepare`, `obligations`, inspect-before-reclaim, digest-approved `argv` scripts, `resource_leases`); Overlap-aware Checkpoints + `merge-tree` `compare`; Context Engineering (`context_transfers`, `ForkThread`/`MergeBack` + `thread_history_members`, Scoped Artifact Blackboard, 3-tier cache-aware compaction, zero-LLM `HandoffPackV1`); I-16 Extension Contract Seam + `ExtensionHost`; I-13 Single-Home Multi-Host Federation Seam (`RemoteHostPort`, `environment_links`, `remote_children`, `client_devices`). | `r01`–`r25` |
| **First-Class Extensions (I-16 Seam, Own DB)** | **`orch.schedule`** (cron + `ZoneOffsets`, heartbeat + `HEARTBEAT_OK`, event triggers, misfire/overlap policies); **`orch.workgraph`** (task DAGs, living spec contract/narrative split, pure readiness, `Unreachable` propagation, `proposed` backlog gate); **`orch.candidates` & `orch.panels`** (Best-of-N with deterministic checks + blinded judge, Zonda `ProjectStore.preview` Spotlight, bounded Advisor/Committee); **`orch.teams`** (peer boards, lateral authority intersection, hop/pair caps, taint tracking, SQL stall detection); **`orch.landing`** (soft scope claims, `merge-tree` conflict preflight, resumable landing queue, Zonda semantic rebase); **`orch.remote`** (SSH M6, companion M7, audited E2E relay M8); **`orch.telemetry`** (OTel export). | `r01`, `r02`, `r03`, `r04`, `r05`, `r06`, `r09`, `r12`, `r17`, `r18`, `r19`, `r21` |
| **Explicitly Deferred (`DEFER`)** | Live Thread Handoff across daemons (M8+ additive `migrated_to_environment_id`, `r21`); Container/microVM sandboxes (plugs into `IsolationKind.Host`, `r14`); Embedded host browser/terminal automation plugins (`HostTools`, `r02`); External issue-tracker two-way sync (`orch.workgraph` bridge, `r06`/`r11`); Multi-user RBAC & SSO (`r14`); CRDT concurrent doc editing (`App A #4`); Prompt-cache cross-session KV sharing (`r22`). | `r02`, `r06`, `r11`, `r14`, `r21`, `r22` |

### D.3 Explicitly Rejected Anti-Patterns (`R-01`..`R-14`)

| ID | Rejected Anti-Pattern | Market Source(s) | Why Rejected in Zonda |
|---|---|---|---|
| **R-01** | **LLM Patrol / Watchdog Supervisors** | Gas Town (`r12`), Beads (`r12`) | Burns tokens continuously on polling loops, hallucinates false restarts, and fails when the watchdog model itself stalls. Replaced by deterministic `ProgressGuard`, `DueHintScheduler`, `ActivityProbe`, and SQL stall queries (§5.7, §5.9). |
| **R-02** | **Prompt-Only / Skill-Only Orchestration** | Paradev (`r07`), Paseo (`r04`) | Relying on system prompts to enforce budgets, DAG dependencies, or completion handshakes fails under prompt injection and context compaction. All invariants live in transactional SQLite + Blood types. |
| **R-03** | **Heuristic TUI Screen-Scraping (`tui-idle`)** | Herdr v0 (`r05`), Orca (`r02`) | Fragile against ANSI spinners, terminal resizes, and prompts; creates false idle/completion detections. Replaced by structured provider protocols (ACP, Claude `stream-json`, Codex `app-server`) and explicit `report_outcome` (§6.5, §7.3). |
| **R-04** | **Blind Git Worktree Deletion on Close** | Multiple ADEs (`r02`, `r07`, `r18`) | Silently destroys uncommitted or unpushed work when a user closes a tab or a child errors. Replaced by linear `ExitProof` + refuse-on-dirty inspection requiring explicit human `risk_digest` confirmation (§6.8; never auto-committing arbitrary untracked blobs into Git). |
| **R-05** | **Raft / Multi-Master SQLite Replication** | Distributed ADE proposals (`r21`) | Split-brain hazards, huge complexity, and incompatible with local-first `bsqlite`. Replaced by Invariant I-13 ("One Home Per Thread") + pull-only observation + owed-stop recovery (§7.5). |
| **R-06** | **Temporal-Style History-Replay Workflow Determinism** | Temporal (`r16`) | Re-executing imperative code against an event tape creates non-determinism footguns on every code edit and version bump. Replaced by explicit version-pinned Reducer Workflows + prompt-hashed activity cache (§8.5). |
| **R-07** | **Auto-Approve on Timeout (`OnTimeout.Allow`)** | Unattended automation tools (`r20`) | Turns a missed notification or hung UI into silent privilege escalation. `OnTimeout` deliberately has NO `Allow` variant (§3.2, §9.1). |
| **R-08** | **Unsandboxed Auto-Approving Plugins** | Paseo (`r04`), IDE plugins (`r14`) | Third-party hooks that can return `Allow` bypass human approval boundaries. `ExtensionHost` policy hooks are strictly **deny-only** (`Deny \| Abstain`, §8.5, §9.1). |
| **R-09** | **Silent Queue Eviction on Overflow** | OpenChamber (`r08`) | Silently dropping a queued user instruction when a queue fills destroys user trust and causes silent data loss. Replaced by explicit `Disposition.RejectedQueueFull` (§6.6). |
| **R-10** | **Shared-Holder Multi-Process OOM Blast Radius** | Herdr (`r05`) | Hosting dozens of heavy workspaces/providers in one unbounded process causes cascading OOM kills. Enforced via `< 50 MB` control-plane RSS cap, `DelegateLaunchAdmission`, and per-provider process isolation (§4.6, §5.3). |
| **R-11** | **Client-Hosted ACP `fs/*` File Editing Callbacks** | Legacy ACP specs (`r15`) | Redundant with modern coding agents' native sandboxes and adds huge TOCTOU/surface risk. Dropped from `pkg/acp` scope; `ConfinedFs` stays strictly for host file ops (§7.3, §9.5). |
| **R-12** | **Dynamic Mid-Session Tool List Mutation** | Dynamic MCP servers (`r13`, `r22`) | Mutating `tools/list` mid-session busts provider prompt caches (5–10x cost spike). Replaced by sorted fixed session tool list + deferred `tool_search`/`tool_call` (§6.9). |
| **R-13** | **Agent-Writable Persistent Project Memory** | Naive memory stores (`r22`) | Lets a single prompt-injected subagent permanently poison future sessions across the project. `project`-scope artifacts are strictly human-promoted (`PromoteArtifact` + `HumanAuthority`, §6.10). |
| **R-14** | **Unbounded LLM-Summarized Handoffs on Every Switch** | Naive handoff chains (`r22`) | Slow, expensive, and lossy/hallucinatory across multi-hop delegation. Replaced by deterministic zero-LLM `HandoffPackV1` (`<= 6,000` tokens + pinned artifacts, §8.4). |

---

## Appendix E: V3 Adversarial Consistency Audit Log (Neon High #2 × Fable 5.2 High — 27/27 Consensus)

Following V3 synthesis, **Neon High #2 (Inconsistency Finder)** and **Claude Fable 5.2 High (Adjudicator/Disprover)** conducted 4 rounds of compiler-verified adversarial debate against `tools/blood` `0.0.25`, reaching **100% unanimous consensus on 27 concrete fixes (`F-01`–`F-18` + `N-01`–`N-09`)**, all integrated into this V3 Final specification:

| ID | Severity | Spec Section(s) | Consensus Resolution Applied |
|---|---|---|---|
| **F-01** | **P0** | §1, §2.4, §4.4, §5.4, §7.1, §7.3, §10.3 | Sealed all 4 linear prompt-dispatch tokens (`ClaimedRun`, `BarrierReceipt`, `DispatchedRun`, `RefusedRun`) + `AttemptKey` in package `orch.store`, `namespace orch.store` with `priv` fields; added `ClaimedRun.for_attempt` (flow token) + `abandon`, `BarrierReceipt.into_dispatched`/`into_refused`, `DispatchedRun.finalize_run`/`hold_unknown_outcome`, `RefusedRun.settle_refused`; updated `WriteReq.RecordPromptDispatched` (`claimed: ClaimedRun`, Clause 1 precondition, Clause 2 ambiguous-`COMMIT` mint rule); made `ProviderAdapter.start_turn` infallible returning must-consume plain `pub enum StartTurnOutcome`; added Clause 3 `ProviderBatchUnit.RecordPromptRefused` (cancelling unsettled `Turns` effects of `run_id` before re-enqueuing `ProviderTurnRestart`). |
| **F-02** | **P0** | §2.4, §3.2, §4.4, §9.1, §9.3, §10.4 | Sealed `AuthContext` fields `priv` with per-principal constructors (`for_human`, `for_agent`, `for_system`, `for_peer`, `for_extension`) + read accessors; added CI source allow-list test for `HumanAuthority.from_auth` and `AuthContext.for_human` (§10.4); reworded guarantee to honest 3-layer defense; pinned `human_auth: Option<HumanAuthority>` on `WriteReq.CommitCommand` (consumed via `HumanAuthority.redeem` on every path including `Duplicate`); forwarded `auth` in `deposit_secret_answer`; added dedicated `Command.AnswerUserQuestion` and canonicalized the human-only command list. |
| **F-03** | **P0** | §4.4 | Added mandatory `NOT NULL` columns `actor_kind, actor_id` (using `DomainEvent`'s `Principal` mapping) to Step 3a `INSERT INTO command_receipts`. |
| **F-04** | **P0** | §2.4, §3.2, §4.4, §6.8, §7.1, §8.3 | Placed `StepPermit` in `orch.store` (minter's home package+namespace); moved pure value DTOs (`SelectionTransitionSupport`, `ContextCapabilities`, `ProviderCapabilities`, `RuntimeRequestOpenPayload`, `CheckpointRef`, `IsolationHandle`) down to `orch.core`; clarified `orch.runtime` passes registered-kind `Vec`s directly into `StoreWriter`'s start parameters. |
| **F-05** | **P0** | §3.2, §5.9, §6.8, §7.1 | Fixed all 5 compiler-reproduced `@derive` errors: removed `Copy` from `ProgressVerdict` & `WorkspaceLocality`; removed `@derive(Eq)` from `OpenSessionReq` (`std.Redacted` has no `Eq`); added `std.Json` to `DomainEvent` & `AdapterKind`. |
| **F-06** | **P0** | §3.2, §4.4, §5.4 | Pinned `HostCheckRun` terminal failure settlement to `verdict = 'lost'` (`CheckVerdict.Lost`); defined `pub enum CheckVerdict` in §3.2 and typed `EffectSettlement.HostCheckRecorded.verdict: CheckVerdict`. |
| **F-07** | **P0** | §3.1, §3.2, §4.2, §6.4, §8.1, §10.3 | Defined closed `NativeChildState` matching `ck_native_child_state` (adding `'completed'`, `'cancelled'`); aligned `NativeChildRun` fields with `native_child_runs`; fixed column `state` (`state IN ('running', 'requires_action')` → `'cancelled'`) across §6.4, §8.1, and §10.3. |
| **F-08** | **P0** | §5.4 | Split `DelegatedTaskLaunch` terminal failure settlement: sets `delegated_tasks.status = 'failed'` ONLY on `'refused'`; keeps non-terminal (`needs_work = 1`, `WaitReason.RemoteUnreachable`, operator attention item) on `'outcome_unknown'` (preserving I-13). |
| **N-01** | **P0** | §1, §2.4, §5.2 | Unified `NoLocks`/`ThreadHeld`/`DescendantHeld` across §1, §2.4, and §5.2 to compiled `lock_thread`/`unlock_thread`/`lock_descendant`/`unlock_descendant` API (removing illegal `view _h:` syntax) with honest compile-time (`use_after_move`/missing `NoLocks`) vs runtime (`LockRankViolation`, `BLOOD_RT_LOCKDEP=1`) split. |
| **N-02** | **P0** | §2.4, §3.2, §4.4, §6.8 | Added explicit §2.4 cross-package linear token law (all `priv` fields, defined in minter's package+namespace, never minted by external service impls, `pub` `redeem`/transition functions in home namespace) and enforced it across `F-01`, `F-02`, `F-04`, and `F-10`. |
| **N-03** | **P0** | §4.4 | Added manual `impl std.SipHash for QuotaBlockKey` so `std.SecureMap<QuotaBlockKey, LaunchBucket>` compiles cleanly. |
| **N-04** | **P0** | §3.1, §3.2 | Fixed `validate_id_bytes` (`kind.clone()` on `InvalidId` fails) and `lower_agent_command` (`move cmd: AgentCommand`, `match move cmd`, owning `caller.principal()` accessor) to compile cleanly in Blood `0.0.25`. |
| **F-09** | **P1** | §4.2, §4.5 | Dropped FK on `delegated_tasks.child_thread_id` (preventing bottom-up subtree purge deadlock); nulled cross-thread `context_transfers.base_transfer_id` before step 6; pinned `Forked` threads `parent_thread_id = NULL`; deleted thread-owned `artifact_pins` before holder rows + added `EffectKind.ThreadArtifactsCleanup` contract; fixed step 3 `check_receipts` delete via `WHERE task_id IN (SELECT task_id FROM delegated_tasks WHERE parent_thread_id = ?1)`. |
| **F-10** | **P1** | §2.4, §4.4, §6.8 | Made `StepPermit` (`orch.store`) and `ExitProof` (`orch.runtime`) fields `priv` (preventing foreign field retargeting); unified `ExitProof` to §6.8 inspect-before-remove (subsequently simplified per owner review to remove `rescue_dirty` auto-commits in favor of refuse-on-dirty + human `risk_digest` confirmation); `IsolationProvider.prepare` consumes `StepPermit` via `StepPermit.redeem` (removed `settle_step`); added `ExitProof.redeem`. |
| **F-11** | **P1** | §3.2, §5.9, §6.1, §6.5 | Unified `OutcomeKind` (`Done \| Partial \| Blocked \| Failed \| Cancelled \| NeedsDecision \| Stuck \| EndedWithoutReport`) and `OutcomeReport` across §3.2, §5.9, §6.1, and §6.5 (paired with `N-06`). |
| **F-12** | **P1** | §3.1, §3.2, §4.2, §4.4, §4.5, §5.7, §6.7, §6.10, §9.1 | Dropped `status = 'armed'` on `due_timers` (deleted on fire/cancel); standardized `spawn_groups.deadline_at`; added `review_gates` table + `ReviewGateState` + §4.4/§4.5 integration; added `effect_outbox.resolution_note`; aligned `approval_decisions` columns in §9.1; removed nonexistent `unread` in §4.4 and fixed Rank 4 `Unread` to compare `threads.last_sequence > threads.seen_sequence`. |
| **F-13** | **P1** | §3.3, §6.6 | Fixed `OnTimeout` in §3.3 C (`Deny \| PauseThread \| CancelRun`) and `HoldReason`/`HoldQueue` in §6.6 (`HoldReason.UserEditing` and thread-level `threads.queue_paused = 1`). |
| **F-14** | **P1** | §3.2, §6.8 | Added `@std.Json(deny_unknown_fields)` to `ProviderCapabilities`, `ContextCapabilities`, and `WorkspaceLocality`. |
| **F-15** | **P1** | §7.1 | Added `respond_secret_request`, `probe_activity`, and `fork_session` (inserting returned child `SessionHandleId -> AdapterKind`) to `ProviderMux` dispatch. |
| **N-05** | **P1** | §3.2, §3.3, §4.2, §4.4, §8.1, §10.3 | Added `AttemptStatus.Refused` / `'refused'` to `ck_attempts_status`; excluded `status = 'refused'` attempts from §8.1 earlier-dispatch predicates; split §3.3 A `RefusedBeforePrompt` by `retryable` & `restart_resend_count < 3`, wired to `ProviderBatchUnit.RecordPromptRefused`. |
| **N-06** | **P1** | §3.2, §6.1, §6.5 | Separated wire `AgentOutcomeReport` + `AgentEvidence` + `AgentOutcomeKind` (6 agent-reportable variants only); `lower_agent_command` stamps `Provenance.ClaimedByAgent` and leaves `attempt_id: .None` for `StoreWriter` to bind from `runs.active_attempt_id`. |
| **F-16** | **P2** | §3.2, §4.3 | Added `RuntimeRequestRespond` to `AdmissionClass.Interrupt` comment; fixed inverted `EffectOutboxEntry.restore_files` doc comment; added `seq_order` to `EffectOutboxEntry` and aligned §4.3 Query 1b `SELECT` list. |
| **F-17** | **P2** | §1, §3.1, §3.2, §8.5, §8.6, §9.1, §10.3 | Fixed `AcknowledgeWaitTask` → `AcknowledgeTask`, `created_at_stop_epoch` → `created_at_stop_seq`, `NativeRuntimePolicy` → `NativeChildPolicy`, `"19 ID newtypes"` → `"31 ID newtypes"`, `"Five"` → `"Eight first-class extension packages"` (+ `orch.remote` & `orch.telemetry` rows), `causation_depth: u32`, and added `priv capability_ceiling: CapabilityProfile` on `AuthContext` with `Cap_k.layers = C_auth.capability_ceiling().layers ++ Cap_p.layers ++ [R.layer]`. |
| **F-18** | **P2** | §3.2, App B, App C | Added `queue_paused`, `progress_revision`, `progress_phase`, `progress_text` to `ThreadProjection` and `subject_digest`, `expires_at` to `RuntimeRequestProjection`; added superseded-in-V3 historical notes to Appendices B & C headers. |
| **N-07** | **P2** | §3.3, §5.4, §8.1 | Unified `UserQuestion` recorded-answer recovery across §3.3, §5.4, and §8.1: in one TX, sets `answer_delivery = 'undeliverable'` and enqueues recorded answer as next queued `Message` with no Rank-1 card; other 3 kinds set `undeliverable` + Rank-1 card. |
| **N-08** | **P2** | §8.5 | Fixed wrong anti-pattern citation `R-12` → `R-06` for Temporal-style history replay. |
| **N-09** | **P2** | §3.1, §3.2 | Defined all 14 closed enums named in §3.1 (`AttentionState`, `BlockReason`, `BudgetState`, `CheckVerdict`, `CompactionState`, `CompactionTier`, `DecisionGateStatus`, `HoldClass`, `JoinStatus`, `ObligationState`, `RemoteLaunchState`, `TransferKind`, `TransferStatus`, `WaitState`) plus `ReviewGateState` and `NativeChildState` matching their exact §4.2 DDL `CHECK` constraints. |
