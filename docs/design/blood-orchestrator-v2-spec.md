# Blood Orchestrator V2 — Standalone Architecture & Zonda Integration Specification

- **Status:** Design Specification (Implementation-Grade — Round 3 Final Sign-Off Revision)
- **Reference Baseline:** `pingdotgg/t3code` Orchestrator V2, commit `92081c37e1b4a435a3c46e266645311da8bc2ec7` (synthesized from research dossiers `slice-01.md` through `slice-30.md`)
- **Target Runtime:** Blood `0.0.25` (`tools/blood`, upstream commit `427981f4`), pure-Blood `bsqlite` (`pkg/vendor/bsqlite`), pure-Blood `schedule` (`pkg/vendor/schedule`), zero C FFI in all `orch.*` library packages (optional OS-confined `ConfinedFs` lives in host adapter / opt-in `.Libc` boundary)
- **Primary Adopter:** Zonda (`apps/zondad` subagent architecture over `zonda.acp`, `pkg/snapshots`, and Zonda's MCP/edit gate)

---

## 1. Executive Thesis & Core Invariants

T3 Code's Orchestrator V2 is not a prompt loop around an LLM SDK; it is a **single-writer, event-and-projection-coupled, transactional control plane** that turns multi-provider, multi-agent execution (with streaming, interruption, crash recovery, subagent trees, approvals, worktrees, checkpoints, and compaction) into deterministic state transitions backed by SQLite.

Porting this architecture to Blood `0.0.25` does **not** mean porting Effect-TS idioms (`Ref`, `Fiber`, `Deferred`, `Layer`, `Schema`, closure tables, `WeakMap` caches, SQLite triggers, or expression indexes) line-for-line. It means preserving the **12 load-bearing invariants** below while expressing them idiomatically with Blood's algebraic services (`shareable service` / `layer`), linear resources (`Database`, `Statement`, `Task`, `std.sync.Channel`, `CancelSource`), closed enums (zero `dyn`, zero stored capturing closures), and `bsqlite`'s verified pure-Blood SQL subset.

| # | Core Invariant | T3 Code `92081c37` Citation | Why It Is Load-Bearing |
|---|---|---|---|
| **I-1** | **Single-TX 5-Artifact Atomic Commit + Ordered Post-Commit Publish** | `EventSink.ts:465-501`, `EventSink.ts:1401-1519`, `OrchestrationCommandReceipts.ts:122-153`, `ProjectionStore.ts:3511-4681` | Receipt reservation (`ON CONFLICT DO NOTHING RETURNING`), event append, authoritative projection mutation, unsettled-effect cancellation, and new effect outbox enqueue happen in **one** SQLite transaction inside the single `StoreWriter` actor task. Because `StoreWriter` is the sole writer, commits are strictly ordered; immediately after `COMMIT` (still on the writer task in a non-blocking `defer`/uninterruptible publish step), events broadcast in exact `sequence` order and repeatable cap-1 wake channels signal affected outbox lanes, guaranteeing subscribers never observe out-of-order sequences or miss a wake. |
| **I-2** | **Authoritative Projections + Bounded Prunable Event Log** | `docs/internals/01_architecture.md:50-53`, `ProjectionMaintenance.ts:873-881` | Projections (`threads`, `runs`, `turn_items`, `delegated_tasks`, `runtime_requests`, `effect_runnable_heads`, `thread_search_docs`/`thread_search_fts`) are the sole source of truth for runtime decisions; old events are bounded and pruned. `event-log-pruned-through` is persisted **before** deleting events so any stale replay cursor is deterministically forced to resync from snapshot. |
| **I-3** | **Strict Non-Reentrant Total Lock Hierarchy** | `Orchestrator.ts:21006-21148`, `Orchestrator.ts:21351-21354`, `ThreadCommandExecutor.ts:8-32`, `KeyedLock.ts:17-53` | Locks are acquired strictly in order `deletion → messageIntake → parentThread (ancestor) → childThread (descendant)`. Locks are non-reentrant. Background child-completion reactions **release the child thread lock before acquiring the parent thread lock**, eliminating parent/child AB-BA deadlocks across arbitrary delegation depth. |
| **I-4** | **4-Lane Transactional Outbox with Causal Per-Thread FIFO + 3 Explicit Bypasses** | `EffectWorker.ts:1159-1261`, `EffectOutbox.ts:194-213`, `EffectOutbox.ts:461-545`, `183_DeletedThreadCleanupClaims.ts` | Side effects execute asynchronously across 4 bounded lanes (`control`, `turns`, `titles`, `housekeeping`) with soft-slot release (`soft_slot_release_after`) and hard in-flight caps (`hard_in_flight_cap`). Causal ordering checks every `running` row (regardless of order) and every earlier `pending` row on the same thread, except for 3 proven bypasses: (1) `thread-title.generate` isolates to `titles` only, (2) `provider-thread.rollback` with `restore_files = 0` bypasses `checkpoint.capture`, (3) `provider-turn.interrupt` bypasses `provider-turn.steer` (which runs in `turns`). `deleted_thread_cleanup = 1` deprioritizes bulk cleanup behind live work. |
| **I-5** | **No In-Process Lease-Expiry Theft; Deterministic Process-Loss Split** | `137_EffectClaimIndex.ts:7-11`, `EffectWorker.ts:996-1028`, `EffectOutbox.ts:826-866`, `EffectOutbox.ts:1075-1129`, `storageCleanup.ts:2212-2218` | In-process worker slots never steal another live task's running effect on a wall-clock lease timeout (preventing split-brain duplicate provider turns). In-flight cancellation uses `race { execute(), cancel_src.token().wait() }` plus DB `was_cancelled` verification. Only process startup calls `reconcileAfterProcessLoss`, deterministically cancelling both `pending` and `running` rows of the 7 `PROCESS_BOUND` effect types and requeuing `running → pending` for the 11 `REPLAY_SAFE` effect types. `failed` outbox rows are **never auto-pruned** because deleted-thread worktree cleanup guards depend on them. |
| **I-6** | **Prompt-Dispatch Barrier, Delivery Proof & Bounded Continuation Budget** | `ProviderRuntimeRecoveryService.ts:275-330`, `:568-605`, `:760`, `:1431-1444` | `prompt_dispatched_at` is committed durably (`synchronous = FULL`) **before** prompt bytes cross to the provider, and `prompt_accepted = 1` proves provider acceptance. On startup, `reconcileAfterProcessLoss` runs **before** recovery enqueues new effects: never-dispatched runs resend up to `MAX_RESENDS = 3` (skipping stopped runs); dispatched-but-unaccepted runs treat outcome as unknown (reconcile via strong native turn ref, else hold with `queue_held = 1` for explicit user review); accepted runs with strong refs resume up to `MAX_CONTINUATION_CHAIN = 3` (clean shutdown does not increment `process_loss_count`). |
| **I-7** | **CAS Gates & Stored-State-Wins Merges Inside Commit TX** | `EventSink.ts:505-662`, `EventSink.ts:777-796`, `EventSink.ts:1059-1171`, `RunExecutionService.ts:1098-1244`, `RunExecutionService.ts:1722-1794` | Every provider ingestion or finalization commit executes inside a transaction guarded by `writeIfRunCurrent`, `writeIfProviderThreadOwner`, `guardPendingRequestCancellations`, `keepRecordedAnswer`, `keepNewerContextUsage`, and `updateDelegatedCompletionOnly`. Stop vs late-provider-event races resolve cleanly in SQLite without lost interrupt receipts or resurrected answers. |
| **I-8** | **Durable Parent-Run Generation/Cohort Delivery & `workState` Derivation** | `orchestrationV2.ts:887-922`, `Orchestrator.ts:18561-18740`, `OrchestratorMcpService.ts:2680-2735`, `subagentProjection.ts:423-497` | Delegated task completions batch into parent-run cohorts (`pending → claimed → delivered → acknowledged | disposed`) fenced by monotonic cohort `generation` (appending to a queued wake under the same generation, leaving siblings `pending` while a wake is in flight, and reverting `claimed → pending` on wake failure). `mode: "wait"` upgrades `completion_wake` to `always` in an uninterruptible finalizer and on startup recovery so results are never stranded. `workState` (`Idle | Working | WaitingForChildren | ResultAvailable`) counts non-held queued runs as `Working` and holds completion until all nested descendants reach `ResultAvailable`. |
| **I-9** | **3-Lane Sparse Integer Queue Ordering (`QueuedRunOrder`)** | `QueuedRunOrder.ts:11-110` | Queued runs partition into 3 lanes (`completion`, `notification`, `message`) using integer spacing (`QUEUE_GAP = 2_000_000`) for within-lane ordering, steer insertions, and `MoveQueuedRun` reordering, then 3-way k-merge by `requested_at` across lanes (skipping `queue_held = 1` runs). Completion wakes and notifications never starve behind queued user messages. |
| **I-10** | **Server-Verified Caller Authority, Strictly Monotonic Privilege Narrowing & Under-Lock Enforcement** | `delegatedTaskModes.ts:14-90`, `DispatchModeLimit.ts:26-29`, `Orchestrator.ts:14305-14322`, `Orchestrator.ts:20610-20720` | Authority comes strictly from server-verified `AuthContext` (never wire command fields). Child runtime modes (`approval-required < auto-accept-edits < auto < full-access`) and interaction modes (`plan < default`) may only narrow, never escalate. Under the thread lock, receipt lookup runs **first** (replaying accepted commands idempotently), then mode/ceiling/fan-out/stop gates run; gate refusals return `RejectedWithoutReceipt` so callers can retry after approval or mode change. |
| **I-11** | **Capability-Driven, Fail-Closed Provider Session Transitions** | `ProviderSessionTransitionPolicy.ts:29-85`, `ProviderSessionManager.ts:1282-1312`, `ProviderSessionManager.ts:2065-2193` | A pure function `decide_provider_session_transition` checks availability and continuation compatibility first, evaluates every changed dimension independently (model/options, instance, runtime mode, workspace, interaction mode), and returns the **most severe** outcome (`Reject > CreateWithHandoff > RestartAndResume > SwitchModelInSession > Reuse`), failing closed whenever an adapter omits a declaration. Session release is generation-fenced and runs in `defer`. |
| **I-12** | **Subscribe-Before-Highwater, Bounded Streaming & Ephemeral Terminal Ring** | `LiveStreamBudget.ts:439-501`, `ProviderCommitBatch.ts:117-143`, `CommandOutputHub.ts` | Live subscribers attach *before* reading the high-water snapshot so zero events slip the gap, buffered by ACK-credited budgets (1,000 items / 8 MiB). Provider deltas coalesce order-preservingly (`ProviderCommitBatch`, savepoint-isolated per unit, append-only chunked persistence). High-volume shell/command output streams through a 64 KiB ANSI-folding ephemeral ring (`CommandOutputHub`) instead of bloating SQLite. |

---

## 2. Standalone Blood Library Architecture & Package DAG

### 2.1 Package Decomposition & Dependency DAG

The library lives as a clean set of pure-Blood packages under `pkg/` (or a standalone Blood workspace with the same layout). Following Zonda's `docs/blood/adr/0002-repo-layout.md` and `docs/adr/0001-crate-dag-and-boundaries.md`, **zero C FFI** is permitted anywhere in the orchestration library. Packages are split so domain logic and protocol contracts remain `caps: []` and compile/test in ~1–2 s without pulling in `bsqlite`, host processes, or UI.

```mermaid
flowchart TD
    Core["orch.core (caps: [])<br/>IDs, domain types, state machines,<br/>std.FieldPatch&lt;T&gt;, transition policy, QueuedRunOrder,<br/>JSON Schema subset validator, streaming redaction"]
    Store["orch.store (caps: Clock, Fs, Stdio)<br/>bsqlite schema, migrations, EventSink,<br/>ProjectionStore (single module), EffectOutbox,<br/>effect_runnable_heads, Receipts, HistoryPaging"]
    Mcp["orch.mcp (caps: [])<br/>CoreToolId, HostTools port, Visibility bitmask,<br/>ToolFailures, tool_search, submit_output,<br/>layered on upstream Blood pkg/mcp + pkg/jsonrpc"]
    Runtime["orch.runtime (caps: Clock, Fs, Random, Scheduler, Stdio)<br/>Orchestrator, ThreadLocks, 4-Lane EffectWorker,<br/>DelegateLaunchAdmission, ProviderMux, RunExecution,<br/>Recovery, Streaming, LiveStreamBudget, DueHint"]
    Ext["orch.extensions (caps: Clock, Fs, Process, Random, Scheduler, Stdio)<br/>Optional extensions:<br/>WorktreeIsolation (pure-Blood std.sys.Process git CLI),<br/>GitCheckpoint, Compaction, Handoff, Workflows, WallSchedule"]
    Host["Host Adapter (e.g. apps/zondad/orch, adds Libc only for ConfinedFs)<br/>ProviderMux wiring (ACP + others), pkg/snapshots checkpoint,<br/>HostTools, ConfinedFs (DirFd), Zonda Gate/Caller bridge"]

    Store --> Core
    Mcp --> Core
    Runtime --> Core
    Runtime --> Store
    Runtime --> Mcp
    Ext --> Core
    Ext --> Store
    Ext --> Runtime
    Host --> Runtime
    Host --> Ext
```

**Strict DAG Rules & Upstream Blood Package Reuse:**
1. `orch.core` depends **only** on Blood `std`. Zero `bsqlite`, zero `schedule`, zero `zonda.*`, `caps: []`.
2. `orch.store` depends on `orch.core` and `bsqlite`. It owns every SQL statement, schema migration, transaction boundary, and `bsqlite` linear lifecycle, directly adopting `bsqlite.Database.returning_params` (`database.blood:464`) and `bsqlite.Database.transaction_immediate` (`database.blood:519`). No other package writes SQL. All projection mutations live in one module (`orch.store.projections`) verified by a rebuild-and-compare test. The DB `std.crypto.SipKey` is **injected** from the host/caller (`orch.store` keeps `caps: [.Clock, .Fs, .Stdio]` without needing `.Random`, and tests pass a deterministic fixed key).
3. `orch.mcp` depends on `orch.core` plus vendored upstream Blood `0.0.25` (`427981f4`) `jsonrpc` (`caps: []`) and `mcp` (`caps: []`) packages (vendored into `pkg/vendor/` with `batches` omitted per workspace rules). Instead of rebuilding JSON-RPC 2.0 or MCP server framing, `orch.mcp` layers orchestration tool descriptors, `CoreToolId` + pluggable `HostTools`, visibility bitmasks, deferred `tool_search`, and `submit_output` directly atop upstream `mcp` + `jsonrpc`.
4. `orch.runtime` depends directly on `orch.core`, `orch.store`, `orch.mcp`, and `schedule` (`pkg/vendor/schedule`) — **no `StorePort` abstraction** (decided in Appendix A #3: Blood layers already virtualize `Fs`, `Clock`, `Random`, and `Tasks`, avoiding duplicate store DTOs). It declares `[.Clock, .Fs, .Random, .Scheduler, .Stdio]` (zero `.Net`, zero `.Process`, zero `.Env`, zero `.Libc`) and interacts with external systems exclusively through pluggable `shareable service` ports (`ProviderAdapter` via `ProviderMux`, `IsolationProvider` via `IsolationMux`, `CheckpointProvider` via `CheckpointMux`, and `HostTools`).
5. `orch.extensions` depends on `orch.core`, `orch.store`, `orch.runtime`, and `schedule`, adding `.Process` for pure-Blood `std.sys.Process` Git subprocess invocations (`git rev-parse`, `git status`, `git worktree add --lock`, `git worktree unlock`/`remove`, and hidden checkpoint ref creation/pruning). It intentionally does **not** depend on upstream `pkg/git` (which pulls `.Env` and FFI-enabled dependencies), keeping **zero `.Env` and zero C FFI** across all five `orch.*` library packages. Workflows (durable activity journal), Git worktree/checkpoint implementations, and cron wall-clock triggers live here—never polluting `orch.core`.
6. **Zero dependency on Zonda** in `orch.*`: Zonda consumes `orch.*` from `apps/zondad/orch`, keeping `zonda.acp` pure (no `zonda.engine` or `orch.*` dependency) and `apps/zonda_ui` off `zonda.engine`. Host-level descriptor-relative filesystem confinement (`ConfinedFs`, §9.5) uses Blood's `std.os.DirFd` (`caps: [.Fs, .Libc]`) and lives strictly in the host adapter (`apps/zondad/orch`) or an opt-in `orch.confined_fs` wrapper package declaring `.Libc`, keeping `orch.extensions` free of `.Libc`.

### 2.2 Exact `package.blood` Manifests

All manifests follow Blood `0.0.25` workspace rules (`Workspace { members: ["./*", "./vendor/**"] }`; no symlinks; no `batches` in vendored manifests).

```blood
// pkg/orch_core/package.blood
/// Pure orchestration domain model, state machines, policy engines, and runtime JSON Schema subset.
Package {
    name: "orch.core"
    src: "."
    caps: []
}
```

```blood
// pkg/orch_store/package.blood
/// Pure-Blood bsqlite persistence layer: schema, EventSink, ProjectionStore, EffectOutbox, Receipts.
/// Caller injects `std.crypto.SipKey`, keeping `.Random` out of runtime store caps.
Package {
    name: "orch.store"
    src: "."
    deps: [
        Dep { name: "orch.core" },
        Dep { name: "bsqlite", caps: [.Clock, .Fs, .Stdio] },
    ]
    caps: [.Clock, .Fs, .Stdio]
    test_caps: [.Clock, .Fs, .Random, .Stdio]
}
```

```blood
// pkg/orch_mcp/package.blood
/// Provider-agnostic MCP/tool registry, CoreToolId + HostTools port, visibility bitmasks,
/// tool_search, and submit_output, layered atop vendored Blood 0.0.25 `mcp` and `jsonrpc`.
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
/// Structured concurrency runtime: Orchestrator, 4-lane EffectWorker, ProviderMux, RunExecution, Recovery, Streaming.
Package {
    name: "orch.runtime"
    src: "."
    deps: [
        Dep { name: "orch.core" },
        Dep { name: "orch.store", caps: [.Clock, .Fs, .Stdio] },
        Dep { name: "orch.mcp" },
        Dep { name: "schedule", caps: [.Clock] },
    ]
    caps: [.Clock, .Fs, .Random, .Scheduler, .Stdio]
    test_caps: [.Clock, .Fs, .Random, .Scheduler, .Stdio]
}
```

```blood
// pkg/orch_extensions/package.blood
/// Optional orchestration extensions: WorktreeIsolation, GitCheckpoint, Compaction, Handoff, Workflows.
Package {
    name: "orch.extensions"
    src: "."
    deps: [
        Dep { name: "orch.core" },
        Dep { name: "orch.store", caps: [.Clock, .Fs, .Stdio] },
        Dep { name: "orch.runtime", caps: [.Clock, .Fs, .Random, .Scheduler, .Stdio] },
        Dep { name: "schedule", caps: [.Clock] },
        // Pure-Blood `std.sys.Process` Git CLI only (zero `pkg/git`, zero `.Env`, zero C FFI).
    ]
    caps: [.Clock, .Fs, .Process, .Random, .Scheduler, .Stdio]
    test_caps: [.Clock, .Fs, .Process, .Random, .Scheduler, .Stdio]
}
```

*(Note: `orch.runtime` depends directly on `orch.store` and declares `caps: [.Clock, .Fs, .Random, .Scheduler, .Stdio]` without `.Net`, `.Process`, `.Env`, or `.Libc`. Deterministic VM tests run under `blood test --engine vm` using `std.tasks.Tasks.Deterministic` + `std.tasks.SimClock` (or `std.sim.SimClockStore`) + `std.sys.MemFs()` + `:memory:` `bsqlite`, complemented by a native `std.tasks.PoolTasks` + real-file WAL suite; see §10.1.)*

### 2.3 Effect-TS to Blood `0.0.25` Architecture Mapping

Every Effect-TS primitive from T3 Code maps cleanly to a verified Blood `0.0.25` construct (verified against Blood commit `427981f4`):

| Effect-TS Pattern in T3 Code | Blood `0.0.25` Replacement | Critical Blood `0.0.25` Rule |
|---|---|---|
| `Context.Tag` service interface | `pub shareable service Name { ... }` | Any service called across `std.tasks.fork` boundaries **must** be `shareable service`. |
| `Layer.effect` / `Layer.scoped` | `pub layer Name.Live(...): Name needs { ... } fails { ... } { ... }` + `provide { L1, L2 } { ... }` | Layers capture `view`/`move` only; mutable cross-task state lives inside `std.sync.Shared<std.sync.Mutex<T>>`. `provide` tears down in LIFO order. |
| `Effect.Effect<A, E, R>` | `fn f(...) -> A needs { R1, R2 } fails { E }` | Explicit checked `fails` error union; no untyped exceptions or `Cause`/`Exit` reflection. |
| `Fiber` / `Effect.forkIn(scope)` | Nested `scope { ... }` + `fork { ... }` → linear `std.tasks.Task<T, E>` hosted inside `@inline OrchestratorRuntime.run(cfg) { rt => ... }` | `fork` requires a lexically enclosing `scope {}` and cannot leave tasks running after a function returns. Fixed channels live in their owning scope and are **borrowed** (`Shareable`) into `fork`; dynamic actors spawn via a Scope 2 supervisor task using a scope-lived `ActorStart` handoff channel (§5.1, §7.3). |
| `Ref<S>` / `SynchronizedRef<S>` | `std.sync.Shared<std.sync.Mutex<S>>` (or single-owner actor `std.sync.Channel<Msg>`) | Never mirror every `Ref` as an independent lock; group per-run or per-manager state under one `Mutex` with explicit lock rank. For linear-containing `S`, use `std.SlotMap<T>` (`?Discard`) inside `Mutex` and release via `Shared.release_mutex_with`. |
| One-shot `Deferred<A, E>` | `std.sync.Channel<Result<A, E>>` (cap 1) or one-shot `std.sync.WaitFlag` | `std.sync.WaitFlag` is a **sticky one-shot** (no reset; once set, beats both cancellation and timeout!). Use `WaitFlag` **only** for true one-shots (one per lock waiter, one per `mode: "wait"` call, one per reader-pool pause epoch). |
| Repeatable signal / wake queue | Bounded `std.sync.Channel<()>` (capacity 1): `try_send(())` ignoring `.Err(.Full { .. })`; wait via `recv()` / `recv_timeout(ns)` | Coalesces repeated wakes cleanly, resets automatically on `recv`, and respects scope cancellation (`ChannelClosed`). |
| In-flight fiber interruption | `race { EffectRace.Finished(execute()), { cancel_tok.wait(); EffectRace.Cancelled } }` | `Channel.recv`/`send`, `sleep`, and `WaitFlag.wait_cancel` watch the calling task's **own scope chain**, not an external `CancelSource`. Store linear `CancelSource` in `std.SlotMap<CancelSource>` + `std.SecureMap<EffectId, SlotMap.Key<CancelSource>>`, hand `CancelSource.share(src)` to the worker, and derive `worker_src.token()` for a typed `EffectRace` (§5.1, §5.4). |
| `PubSub` / `Queue` / `Stream` | Bounded `std.sync.Channel<T>` / `std.sync.Sink<T>` + `LiveStreamHub` | Linear `Channel` must be closed (`Channel.close` borrows) then consumed (`release` / `close_drain` / `into_vec`). In a cancelled scope, `send` and `recv` answer closed immediately—so shutdown uses nested scopes and closes input channels inside-out (§5.8). |
| `Effect.uninterruptibleMask` | `defer` / `errdefer` cleanup blocks + non-cancelled outer scope | Blood masks scope cancellation inside `defer`/`errdefer` on socket/wait boundaries; run session release and final commits inside `defer` or uncancelled outer scopes. |
| `dyn` interfaces / ~40-closure callback bags (`RunExecutionServiceV2StartRootRunInput`, `makeRunControls`) | Closed tagged `enum` dispatch (`ProviderMux`, `WriteReq`) + `shareable service` ports + non-capturing `fn(A) -> B` function tables | Blood `0.0.25` has **zero `dyn`**, **zero generic trait methods**, and **forbids storing capturing closures** in structs. Pass `(ServiceHandle, RunContextIds, Shared<Mutex<State>>)` to named module functions instead. |
| `WeakMap` object-identity caches (`WireProjection`, `LiveStreamBudget`, `RunFinalizationService`) | Stable ID keys (`(ThreadId, ItemId)`, `(Sequence, EventId)`, monotonic `BatchId`) + bounded LRU / per-commit projection | Blood has value/linear semantics, no GC `WeakMap`. Replace pointer identity (`handoff === rewoundHandoff`, `item === row.item`) with explicit ID equality (`HandoffId`, `ItemId`). |
| `Schema.decode` dynamic JSON Schema | Static `@std.Json` for known types + runtime Draft 2020-12 JSON Schema subset evaluator for `submit_output` | See §6.5 & §9.4 (`@std.Json(deny_unknown_fields)` applied recursively to every reachable wire type). |
| `Effect.Schedule` | `pkg/vendor/schedule` (`Schedule`, `Driver`, `RetryBudget`, `CronSchedule`) | Separate monotonic `u64` ns retry schedules from wall-clock `i64` ns `CronSchedule`. Wrap `RetryBudget` in `std.sync.Shared.new(budget)` when shared. |

### 2.4 Linear Resource & Ownership Laws

The following types are `linear` (or wrap linear handles) and obey strict single-owner consumption:
1. `bsqlite.Database` — owned exclusively by the `StoreWriter` actor (one RW connection) and pooled read-only connections (`StoreReaderPool`); closed via `Database.close` on layer teardown.
2. `bsqlite.Statement` — always executed through `bsqlite.Database.exec_params` / `returning_params` / `query_params` (or linear `defer Statement.finish`); **`RETURNING` statements must be drained to `Step.Done` and `finish()`ed before treating the row as durably committed** (handled automatically by `Database.returning_params`).
3. `std.tasks.Task<T, E>` — owned inside nested lexical `scope { ... }` blocks inside `@inline OrchestratorRuntime.run(cfg) { rt => ... }` (and inside the Scope 2 `SessionSupervisor` task's `scope` for dynamically spawned ACP actors) and joined in each scope's `defer` block (consuming `Vec<Task<...>>` via `std.Vec.drain_with`) so both normal and `?`-failure exits drain inside-out before closing DB connections.
4. `std.sync.Channel<T>` / `std.sync.Sink<T>` / `std.tasks.CancelSource` / `std.sync.Shared<std.sync.Mutex<T>>` — released explicitly in reverse acquisition order (`Channel.close` → `Channel.release` for `Discard` items or `Channel.close_drain` for linear items; `CancelSource.close` on every remove/replace/drain path of `SlotMap<CancelSource>`; `Shared.release_mutex` / `Shared.release_mutex_with`).
5. Provider handles (e.g. `zonda.acp.AcpSession`) — owned by a Scope 2 actor task spawned by `SessionSupervisor` via a scope-lived `ActorStart` handoff channel, communicating over a bounded `std.sync.Channel<AcpActorCmd>` (`recv_timeout` 20 ms slices while idle) plus a separate `Shared<Mutex<AcpPrioritySlot>>` (`{ close: bool, interrupt_turn: Option<ProviderTurnId> }`) so `Close` always wakes idle sessions and always beats `InterruptTurn` (§7.3).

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
        fail InvalidId { kind, reason: "length must be 1..=128 bytes" }
    }
    for b in bytes {
        if b < 0x21u8 || b > 0x7Eu8 {
            fail InvalidId { kind, reason: "must contain printable ASCII without whitespace or NUL" }
        }
    }
    s.clone()
}

// Canonical validated ID pattern (repeated across all 19 ID newtypes below):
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
pub struct HandoffId          { priv raw: str }
pub struct SpawnGroupId       { priv raw: str }
pub struct CheckpointId       { priv raw: str }
pub struct SecretHandleId     { priv raw: str }

@derive(Copy, Eq, Hash, Ord, Show, std.Json)
@std.Json(transparent)
pub struct EpochMs { pub ms: i64 }

@derive(Copy, Eq, Hash, Ord, Show)
pub struct MonoNs { pub ns: u64 }

@derive(Copy, Eq, Hash, Ord, Show, std.Json)
@std.Json(transparent)
pub struct Sequence { pub seq: i64 }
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
| **Closed State-Machine Enums** | `ThreadKind`, `ThreadStatus`, `RunStatus`, `AttemptStatus`, `QueueLane`, `DelegationMode`, `CompletionWake`, `DelegatedTaskStatus`, `CompletionDeliveryState`, `RuntimeRequestKind`, `RuntimeRequestStatus`, `RuntimeRequestResponseMode`, `EffectLane`, `EffectStatus`, `NativeRefStrength`, `WorkState`, `ReceiptStatus`, `RuntimeMode`, `InteractionMode` | **YES** (exact closed value set) | `@derive(std.Json)` |
| **Open / Extensible Enums** | `DriverKind`, `TurnItemKind`, `TurnItemStatus`, `EffectKind` (in DB), `IsolationKind`, `CheckpointProviderKind`, `event_type` | **NO** (unconstrained `TEXT`) | Explicit `std.Json` impl mapping known tags and falling back to `Unknown(...)` on persisted reads; strict wire decoders reject `Unknown` |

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
}

@derive(Eq, Show)
pub struct AuthContext {
    pub principal: Principal,
    pub runtime_mode_ceiling: RuntimeMode,
    pub interaction_mode_ceiling: InteractionMode,
    pub allowed_project_id: Option<ProjectId>,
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
    /// Cleared inside a new accepted `SubmitMessage`, tracked follow-up `DelegateTask`,
    /// or `ReleaseHeldRun` TX when no ancestor has an active `stop_requested`.
    pub stop_requested: bool,
    /// Monotonic stop counter incremented on every stop cascade; gates `DelegatedTasksStop`
    /// so stale stop cascades ignore newer runs (`created_at_stop_epoch > target_stop_epoch`).
    pub stop_epoch: i64,
    /// Armed usage-limit resume timestamp (replaces keeping a parked run `Running`).
    pub usage_limit_resume_at: Option<EpochMs>,
    pub usage_limit_source_run_id: Option<RunId>,
    pub latest_turn_ordinal: i64,
    pub fork_run_ids: Vec<RunId>,
    pub compacted_through_run_id: Option<RunId>,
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

@derive(Eq, Show, std.Json)
pub struct RunProjection {
    pub id: RunId,
    pub thread_id: ThreadId,
    pub ordinal: i64,
    pub status: RunStatus,
    pub queue_lane: QueueLane,
    pub queue_position: i64,
    /// When true, the queued run is held for explicit user review and skipped by auto-drain.
    pub queue_held: bool,
    /// True when authored directly by the human user (held user runs keep work_state = Working).
    pub user_authored: bool,
    /// Links this run to a delegated task (enables follow-up tasks on a finished child thread).
    pub delegated_task_id: Option<TaskId>,
    /// Links a usage-limit auto-resume run to the run that hit the usage limit.
    pub usage_limit_continuation_of_run_id: Option<RunId>,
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
    /// Snapshot of `threads.stop_epoch` when this run was accepted (B7).
    pub created_at_stop_epoch: i64,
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
}

@derive(Eq, Show, std.Json)
pub struct ProviderTurnAttempt {
    pub id: AttemptId,
    pub run_id: RunId,
    pub thread_id: ThreadId,
    pub attempt_ordinal: i64,
    pub provider_thread_id: ProviderThreadId,
    pub provider_turn_id: Option<ProviderTurnId>,
    pub native_turn_ref: Option<str>,
    pub status: AttemptStatus,
    /// Committed durably (`synchronous = FULL`) BEFORE prompt bytes are written to provider.
    pub prompt_dispatched_at: Option<EpochMs>,
    /// True only once provider acknowledges prompt receipt (`PromptAccepted` / first turn update).
    pub prompt_accepted: bool,
    pub started_at: EpochMs,
    pub ended_at: Option<EpochMs>,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub cached_input_tokens: Option<i64>,
    pub context_window_tokens: Option<i64>,
    pub context_used_tokens: Option<i64>,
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
}

@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum CompletionWake {
    SettledOnly,
    Always,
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

@derive(Eq, Show, std.Json)
pub struct DelegatedTaskProjection {
    pub id: TaskId,
    pub parent_thread_id: ThreadId,
    pub parent_run_id: RunId,
    pub child_thread_id: ThreadId,
    pub child_run_id: Option<RunId>,
    pub spawn_group_id: Option<SpawnGroupId>,
    pub client_request_id: Option<str>,
    pub role: str,
    pub mode: DelegationMode,
    pub completion_wake: CompletionWake,
    pub status: DelegatedTaskStatus,
    pub completion_delivery: CompletionDeliveryState,
    pub delivery_generation: Option<i64>,
    pub delivery_retry_count: u32,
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

@derive(Eq, Show, std.Json)
pub struct RuntimeRequestProjection {
    pub id: RequestId,
    pub thread_id: ThreadId,
    pub run_id: RunId,
    pub attempt_id: AttemptId,
    pub kind: RuntimeRequestKind,
    pub status: RuntimeRequestStatus,
    pub response_mode: RuntimeRequestResponseMode,
    pub escalated_to_thread_id: Option<ThreadId>,
    pub escalated_from_task_id: Option<TaskId>,
    pub asking_started_modes: ExecutionModes,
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
    Interrupt,   // Control lane: ProviderTurnInterrupt, DelegatedTasksStop
    Foreground,  // Turns lane: non-subagent (root/forked) threads
    Delegate,    // Turns lane: subagent threads
    Other,       // Control non-interrupt, Titles, Housekeeping, threadless/unknown
}

/// Open persisted effect catalog (`§3.1`, P2-10): 18 known variants partitioned strictly
/// into PROCESS_BOUND (7) and REPLAY_SAFE (11), plus `Unknown(str)` for forward-compatible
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
    // --- REPLAY_SAFE (11): requeued running -> pending on process loss ---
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
    /// Decode-only forward compatibility for unknown persisted effect kinds (claimed on Housekeeping
    /// and settled `failed` with `last_error = 'undecodable_effect_row'`).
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
    /// Promoted flag: true when `ProviderThreadRollback` has `restore_files = 0`.
    pub restore_files: bool,
    /// Promoted flag: true for bulk cleanup of deleted threads (deprioritized behind live work).
    pub deleted_thread_cleanup: bool,
    pub dedupe_key: Option<str>,
    pub priority: i64,
    pub attempt_count: u32,
    pub max_attempts: u32,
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
    /// SHA-256 hex digest of canonical command payload (detects conflicting client_request_id reuse).
    pub payload_hash: str,
    pub status: ReceiptStatus,
    pub result_sequence: Sequence,
    pub result_json: Option<str>,
    pub error_code: Option<str>,
    pub created_at: EpochMs,
}
```

```blood
/// Strict wire Command envelope for Human / System callers (`@std.Json(deny_unknown_fields)`
/// applied recursively to every reachable type). Authority and ceilings come strictly from
/// server-verified `AuthContext` passed alongside `Command`—NEVER from wire fields.
@derive(Eq, Show, std.Json)
@std.Json(tag: "type", rename_all: "snake_case", deny_unknown_fields)
pub enum Command {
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
        prompt: str,
        attachments_json: Option<str>,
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
    SteerRun {
        command_id: CommandId,
        thread_id: ThreadId,
        run_id: RunId,
        message: str,
    },
    InterruptRun {
        command_id: CommandId,
        thread_id: ThreadId,
        run_id: RunId,
        reason: Option<str>,
    },
    /// Human-only for `Approval` / `SecretRequest`; server enforces `AuthContext` ceiling.
    /// Plaintext secret values never enter `answer_json` (in-memory `SecretHandleId` only).
    AnswerRuntimeRequest {
        command_id: CommandId,
        thread_id: ThreadId,
        request_id: RequestId,
        answer_json: str,
    },
    DelegateTask {
        command_id: CommandId,
        task_id: TaskId,
        child_thread_id: ThreadId,
        child_run_id: RunId,
        /// Optional existing finished child thread for tracked follow-up tasks.
        reuse_child_thread_id: Option<ThreadId>,
        role: str,
        mode: DelegationMode,
        task_prompt: str,
        target_model: Option<ModelSelection>,
        requested_modes: Option<ExecutionModes>,
        isolation: IsolationKind,
        spawn_group_id: Option<SpawnGroupId>,
        client_request_id: Option<str>,
        output_schema_json: Option<str>,
    },
    CancelDelegatedTask {
        command_id: CommandId,
        task_id: TaskId,
        reason: Option<str>,
    },
    SubmitRunOutput {
        command_id: CommandId,
        thread_id: ThreadId,
        run_id: RunId,
        output_json: str,
    },
    RollbackThread {
        command_id: CommandId,
        thread_id: ThreadId,
        target_run_id: RunId,
        restore_files: bool,
    },
    SettleThread {
        command_id: CommandId,
        thread_id: ThreadId,
    },
    DeleteThread {
        command_id: CommandId,
        thread_id: ThreadId,
        delete_worktree: bool,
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
        child_thread_id: ThreadId,
        child_run_id: RunId,
        reuse_child_thread_id: Option<ThreadId>,
        role: str,
        mode: DelegationMode,
        task_prompt: str,
        target_model: Option<ModelSelection>,
        requested_modes: Option<ExecutionModes>,
        isolation: IsolationKind,
        spawn_group_id: Option<SpawnGroupId>,
        client_request_id: Option<str>,
        output_schema_json: Option<str>,
    },
    CancelDelegatedTask {
        command_id: CommandId,
        task_id: TaskId,
        reason: Option<str>,
    },
    SubmitRunOutput {
        command_id: CommandId,
        output_json: str,
    },
    /// Strictly limited to `RuntimeRequestKind.UserQuestion` on caller's own/descendant threads.
    AnswerUserQuestion {
        command_id: CommandId,
        target_thread_id: Option<ThreadId>,
        request_id: RequestId,
        answers_json: str,
    },
}

/// Canonical pure lowering from `AgentCommand + AuthContext -> Command` (B10).
/// Binds caller thread/run identity strictly from server-verified `AuthContext.principal`
/// (NEVER from wire JSON) and refuses any non-`Principal.Agent` caller.
pub fn lower_agent_command(
    caller: AuthContext,
    cmd: AgentCommand,
) -> Command fails { InvalidAgentMapping } {
    let Principal.Agent { thread_id: caller_thread_id, run_id: caller_run_id, .. } = caller.principal else {
        fail InvalidAgentMapping { code: "unauthorized_principal", message: "AgentCommand requires Principal.Agent" }
    }
    match cmd {
        AgentCommand.DelegateTask {
            command_id, task_id, child_thread_id, child_run_id, reuse_child_thread_id,
            role, mode, task_prompt, target_model, requested_modes, isolation,
            spawn_group_id, client_request_id, output_schema_json,
        } => Command.DelegateTask {
            command_id, task_id, child_thread_id, child_run_id, reuse_child_thread_id,
            role, mode, task_prompt, target_model, requested_modes, isolation,
            spawn_group_id, client_request_id, output_schema_json,
            // StoreWriter reads parent_thread_id / parent_run_id / root_thread_id strictly from `caller.principal`.
        },
        AgentCommand.CancelDelegatedTask { command_id, task_id, reason } =>
            Command.CancelDelegatedTask { command_id, task_id, reason },
        AgentCommand.SubmitRunOutput { command_id, output_json } =>
            Command.SubmitRunOutput {
                command_id,
                thread_id: caller_thread_id,
                run_id: caller_run_id,
                output_json,
            },
        AgentCommand.AnswerUserQuestion { command_id, target_thread_id, request_id, answers_json } =>
            Command.AnswerRuntimeRequest {
                command_id,
                thread_id: target_thread_id.unwrap_or(caller_thread_id),
                request_id,
                answer_json: answers_json,
                // StoreWriter enforces `caller.principal` is Agent -> ONLY `RuntimeRequestKind.UserQuestion`
                // on caller_thread_id or a descendant within `caller.root_thread_id` is permitted.
            },
    }
}

@derive(Eq, Show)
pub struct InvalidAgentMapping {
    pub code: str,
    pub message: str,
}

/// Persisted DomainEvent envelope (lenient decode on read; `Unknown` variant preserves forward compat).
@derive(Eq, Show)
pub struct DomainEvent {
    pub sequence: Sequence,
    pub event_id: EventId,
    pub event_type: str,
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
| `Starting` | `Queued` *(held)* | `ProviderError.OutcomeUnknown` / `TransportClosed` after `prompt_dispatched_at` OR startup recovery when active/earlier attempt has `prompt_dispatched_at IS NOT NULL` & `prompt_accepted == 0` with no strong native turn ref (OR unclean crash user prompt without `has_unclaimed_shutdown_resend`) | Set `queue_held = 1` for explicit user review (never blindly resend); abandon partial attempt; emit `OutcomeUnknownHeldNotice` |
| `Starting` | `Interrupted` | `InterruptRun` before prompt acceptance | Cancel pending `ProviderTurnStart`; emit `InterruptResult` |
| `Starting` | `Failed` | Start/session refusal (`RefusedBeforePrompt`, auth/model failure, `restart_resend_count >= 3`, or `ProviderTurnStart` terminal failure via `failStartingRun`) | Emit `FailureNotice`; release active slot; wake parent cohort if subagent |
| `Running` | `Completed` | Provider terminal `completed` + no unpaired `InterruptRequest` + valid `submit_output` (if schema required) | `CheckpointCapture` (lane `Housekeeping`); update `work_state` (wake parent cohort only when child reaches `ResultAvailable`) |
| `Running` | `Interrupted` | Provider terminal after `InterruptRequest`, interrupt timeout settlement, OR `UsageLimitHint` (sets `threads.usage_limit_resume_at` + arms `DueHint` for a linked continuation run instead of holding active slot; `work_state` stays `Working` while `usage_limit_resume_at IS NOT NULL`) | Cancel queued `ProviderTurnSteer`; emit `InterruptResult`; `CheckpointCapture`; wake parent cohort ONLY if terminal and `usage_limit_resume_at IS NULL` |
| `Running` | `Failed` | Provider terminal error / unrecoverable crash (`process_loss_count > 3`) | Cancel pending runtime requests & steer effects; emit `FailureNotice`; wake parent cohort |
| `Running` | `Starting` *(restart)* | Process-loss recovery on active accepted attempt (strong `native_turn_ref` / resumable, `!interrupt_requested`, `process_loss_count <= 3`) | Cancel prior unsettled `Turns` effects of run; enqueue `ProviderRuntimeContinue` (`Turns`, `dedupe_key = "continue:" + run_id`) |

**Run Invariants:**
1. At most **one** run per thread has `status IN (Starting, Running)` (enforced by partial unique index `ux_runs_active_per_thread`).
2. `finalization` is **single-shot** and emits events in strict protocol order:
   `cascade child stops → handoff tool settle → lost tool calls → abandoned provider turn → attempt terminal → interrupt result / stop reason / failure item → run terminal → provider thread update → restored handoffs + CheckpointCapture outbox enqueue`.
3. Queue drain skips `queue_held = 1` runs and waits until the previous completed run clears `awaiting_checkpoint_capture = false` so the next turn's baseline never races the previous turn's checkpoint capture (if `CheckpointCapture` exhausts retries, its atomic terminal failure handler clears `awaiting_checkpoint_capture = 0` so the thread never wedges).

#### B. `DelegatedTaskStatus` & `CompletionDeliveryState`

| Task Status | Allowed Next | Delivery State Transitions | Invariant |
|---|---|---|---|
| `Pending` | `Running`, `Cancelled`, `Failed` | `Pending` | Created atomically with child thread (or follow-up run on existing finished child thread) + child `Queued`/`Starting` run. |
| `Running` | `WaitingForInput`, `Completed`, `Failed`, `Cancelled` | `Pending` | Child has live/queued work or active descendants (`work_state != ResultAvailable`). |
| `WaitingForInput` | `Running`, `Cancelled`, `Failed` | `Pending` | Triggered when child emits an escalated `UserQuestion` `RuntimeRequest`; cleared on answer. |
| `Completed` / `Failed` / `Cancelled` | *(terminal)* | `Pending → Claimed → Delivered → Acknowledged`, `Claimed → Pending` (wake retry <= 3), or `→ Disposed` | Task transitions to terminal only when the child thread reaches `WorkState.ResultAvailable`. Terminal status is immutable; `completion_delivery` advances via parent cohort generation CAS (`updateDelegatedCompletionOnly`). |

#### C. `RuntimeRequestStatus`

| From | To | Guard |
|---|---|---|
| `Pending` | `Answered` | Answer authorized from `AuthContext` (`Principal.Human` only for `Approval`/`SecretRequest`; `UserQuestion` also answerable by parent via `pending_request`) and validated against `asking_started_modes`; `keepRecordedAnswer` prevents overwriting a recorded answer. Live requests enqueue `RuntimeRequestRespond` (`Control`); post-restart `Message`-mode `UserQuestion`s enqueue the answer as the thread's next queued turn input. |
| `Pending` | `Pending` *(mode downgrade)* | Startup recovery keeps pending `UserQuestion` rows open with `response_mode = Message` so the user's answer is not lost across restart (`ProviderRuntimeRecoveryService.ts:830`). |
| `Pending` | `Cancelled` | Run finalized/interrupted/deleted (`guardPendingRequestCancellations` skips already-answered rows). |
| `Pending` | `Expired` | Provider cancelled request, or startup recovery expired ephemeral `Approval` / `Elicitation` / `SecretRequest` rows whose live provider session ended. |

#### D. `EffectStatus`

| From | To | Guard |
|---|---|---|
| `Pending` | `Running` | Outbox claim transaction selects from `effect_runnable_heads` per `admission_class` in reserve order (`interrupt` before `other` on `Control`; `foreground` before `delegate` on `Turns` with keyset-paged quota filtering; `deleted_thread_cleanup = 0` before `1` on `Housekeeping`), enforcing lane `soft_slots` / `hard_in_flight_cap`, `available_at <= now_ms`, and recomputing runnable heads for `thread_id`. |
| `Running` | `Completed` | Worker completes and commits completion via `SettleEffect` (verifying row not cancelled in DB; retrying settlement on transient `Busy`/`Full`; returning `woken_lanes` for any newly unblocked heads). |
| `Running` | `Pending` | Retryable error with `attempt_count < max_attempts` (backed off via `pkg/vendor/schedule`), OR startup `reconcileAfterProcessLoss` on `REPLAY_SAFE` effect. |
| `Running` | `Failed` | Non-retryable error, undecodable effect row, or `attempt_count >= max_attempts`. Atomically executes the effect kind's terminal failure settlement (§5.4) in the same transaction. **Never auto-pruned.** |
| `Pending` / `Running` | `Cancelled` | Explicit `cancelUnsettled` inside a command TX, OR startup `reconcileAfterProcessLoss` cancelling both `pending` and `running` `PROCESS_BOUND` rows. |

---

## 4. Durable Persistence & `bsqlite` Schema

### 4.1 Verified `bsqlite` Compliance Rules

Every DDL statement, PRAGMA, and SQL query in `orch.store` is audited strictly against `pkg/vendor/bsqlite` (`bsqlite` pure-Blood SQLite 3 engine, verified directly on disk in `pkg/vendor/bsqlite/`):

| Forbidden / Caveat in `bsqlite` | Required `orch.store` Design |
|---|---|
| Expression indexes (`CREATE INDEX ... ON t(json_extract(payload, '$.x'))`) | Promote every indexed JSON attribute to a real typed column placed **before** `payload_json` so B-tree scans avoid overflow pages. |
| `WITH RECURSIVE`, `WITH` on DML, or general correlated subqueries (e.g. correlated `NOT EXISTS` in `WHERE`; `bsqlite/README.md:48`) | Store `root_thread_id` and `delegation_depth` denormalized on `threads`; perform tree walks via bounded iterative queries in Blood. Maintain `effect_runnable_heads` inside `StoreWriter` instead of a correlated `NOT EXISTS` claim query. |
| SQLite `TRIGGER`s (any trigger restricts `ALTER TABLE` to `ADD COLUMN` only) | **Zero triggers** in the entire schema (Appendix A #1). Funnel 100% of projection mutations through one module (`orch.store.projections`) inside the single-writer transaction, verified by a rebuild-and-compare test. |
| FTS5 `UNINDEXED` column option (`bsqlite/fts5/fts5.blood:717` rejects any 2nd token with `Error.Unsupported`), FTS5 `trigram`, `OR`/`NOT`/`NEAR` | Use a companion rowid-mapping table `thread_search_docs (doc_id INTEGER PRIMARY KEY, thread_id TEXT NOT NULL UNIQUE)` paired with contentless FTS5 `thread_search_fts(title_norm, summary_norm, cjk_bigrams, content='', contentless_delete=1, tokenize='unicode61 remove_diacritics 2')`. Set FTS `rowid = doc_id`, join back via `thread_search_docs`, query AND-only `MATCH`, and pre-tokenize CJK bigrams in Blood. |
| Partial-index `ORDER BY ... LIMIT` does not trim (`bsqlite/query/index/access.blood:257`, `query/exec.blood:828` keep `all_stripped = false`, collecting up to `MAX_INDEX_IDS = 1_048_576`) | Use **non-partial** covering indexes for bounded `ORDER BY ... LIMIT` claim hot paths (`idx_effect_runnable_heads_claim`), and pair any remaining partial indexes with **explicit `INDEXED BY <idx_name>`** AND syntactically implied top-level `WHERE` conjuncts. |
| `PRAGMA auto_vacuum = INCREMENTAL`, `temp_store = MEMORY`, `wal_checkpoint(NOOP)`, `VACUUM INTO`, `ANALYZE`, `EXPLAIN`, `ATTACH` | Open with `journal_mode = WAL`, `foreign_keys = ON`, `synchronous = NORMAL` (upgraded to `FULL` for prompt-dispatch barrier commits), `wal_autocheckpoint = 0`, `busy_timeout = 5000`, `cache_size = -16384`. Checkpoint explicitly via housekeeping (`PASSIVE` / `FULL` / `TRUNCATE`). |
| SQL `'now'` / `julianday(ISO)` (stopped SQL clock frozen at `2026-12-15T16:00:00Z`) | Bind explicit epoch-ms `i64` timestamps (`EpochMs.ms`) as `?` parameters on every write/query. Call `db.set_clock_wall_ns(now_ns)` before any statement that invokes SQL date/time functions. |
| `bsqlite` default `wal_autocheckpoint = 1000` runs inside `COMMIT`, and hard WAL cap `MAX_WAL_PAGES = 262_144` (`Error.ResourceLimit`) | Explicitly set `PRAGMA wal_autocheckpoint = 0` on RW open so commits never stall on auto-checkpointing. Run unified housekeeping checkpoints (`PASSIVE` every 256 commits / `>= 4_096` frames / 30 s idle; `FULL` + `TRUNCATE` backstop at `>= 65_536` frames). Bound every read TX (`<= 50 ms`). |
| `synchronous = NORMAL` power-loss durability window (`bsqlite/README.md:50`) | Process crashes lose zero committed transactions; sudden OS/power loss can roll back recent uncheckpointed WAL commits. To protect the P0-3 prompt-dispatch barrier against power loss, `RecordPromptDispatched` toggles `PRAGMA synchronous = FULL` before `BEGIN IMMEDIATE`, commits `prompt_dispatched_at`, and restores `PRAGMA synchronous = NORMAL` after commit (or stays `FULL` when `strict_durability = true`). |
| Unbounded hash maps / HashDoS on SQLite `GROUP BY`/`DISTINCT`/`IN` | Host injects `std.crypto.SipKey` (from `std.crypto.SipKey.random()`, needing `std.sys.Random`, or a fixed test key in deterministic VM tests) into `bsqlite.Database.open_writer_with_key(path, scratch, key)`, `Database.open_with_key(path, key)`, and `Database.open_memory_rw_with_key(key)`. |
| Stopping after first `RETURNING` row or leaking linear `Statement` | Use `bsqlite.Database.returning_params` (`database.blood:464`) and `Database.transaction_immediate` (`database.blood:519`), which drain to `Step.Done`, call `finish_on_owner`, and roll back on failure automatically. |

**Verified `bsqlite` Limits Respected by Design:**
- Max 64 named `SAVEPOINT`s per transaction (`ProviderCommitBatch` batches up to 64 units using a single rolling savepoint name released after each unit).
- Max 32,766 bound parameters per statement (`IN (?, ...)` queries chunked at `<= 500` params).
- Max 64 MiB single column value / 128 MiB retained query result (all persisted JSON payloads capped well below 4 MiB; large terminal output goes to `CommandOutputHub`, never SQLite).

### 4.2 Complete Normalized `bsqlite` Schema (Migration v1)

**Schema Layout Rules:**
1. Every indexed and frequently filtered column precedes large `*_json` / `text` blobs.
2. **Rowid tables for wide rows** (`threads`, `runs`, `turn_items`, `delegated_tasks`, `runtime_requests`, `context_handoffs`, `orchestration_events`, `effect_outbox`) avoid quadratic B-tree churn and low fan-out; **`WITHOUT ROWID`** is reserved strictly for narrow lookup/KV/chunk tables (`orch_meta`, `command_receipts`, `turn_item_chunks`, `effect_runnable_heads`).
3. **`PRAGMA foreign_keys = ON`** is backed by real `REFERENCES` constraints on load-bearing parent-child relations (verified by referential-integrity + rebuild-compare tests).
4. **Closed vs Open `CHECK` discipline (§3.1):** only closed state-machine enums carry SQL `CHECK (...)`; open extensible columns (`driver_kind`, `turn_items.kind`, `turn_items.status`, `effect_outbox.kind`, `checkpoints.provider_kind`, `event_type`) omit `CHECK` so rolling downgrades never fail inserts/updates.

```sql
-- ============================================================================
-- 1. Metadata & Maintenance State (narrow KV control state)
-- ============================================================================
CREATE TABLE orch_meta (
    key        TEXT PRIMARY KEY NOT NULL,
    value_int  INTEGER,
    value_text TEXT,
    updated_at INTEGER NOT NULL
) STRICT, WITHOUT ROWID;

-- Canonical keys:
--   'schema_version'            -> value_int = 1
--   'event_log_id'              -> value_text = UUIDv4 generated once per DB
--   'event_log_pruned_through'  -> value_int = highest deleted sequence (0 initially)
--   'next_effect_seq_order'     -> value_int = monotonic outbox seq_order counter
--   'last_clean_shutdown_at'    -> value_int = epoch_ms (NULL while process alive; set on clean shutdown)
--   'wal_last_checkpoint_at'    -> value_int = epoch_ms

-- ============================================================================
-- 2. Command Receipts (Idempotency Gate; retained for lifetime of thread)
-- ============================================================================
CREATE TABLE command_receipts (
    command_id      TEXT PRIMARY KEY NOT NULL,
    command_type    TEXT NOT NULL,
    thread_id       TEXT,
    payload_hash    TEXT NOT NULL,
    status          TEXT NOT NULL CHECK (status IN ('accepted', 'rejected')),
    result_sequence INTEGER NOT NULL,
    error_code      TEXT,
    created_at      INTEGER NOT NULL,
    result_json     TEXT
) STRICT, WITHOUT ROWID;

CREATE INDEX idx_command_receipts_thread
    ON command_receipts (thread_id, command_id)
    WHERE thread_id IS NOT NULL;

-- ============================================================================
-- 3. Bounded Domain Event Log
-- ============================================================================
CREATE TABLE orchestration_events (
    sequence      INTEGER PRIMARY KEY AUTOINCREMENT,
    event_id      TEXT NOT NULL UNIQUE,
    event_type    TEXT NOT NULL,
    thread_id     TEXT,
    project_id    TEXT,
    run_id        TEXT,
    command_id    TEXT,
    occurred_at   INTEGER NOT NULL,
    payload_json  TEXT NOT NULL
) STRICT;

CREATE INDEX idx_events_thread_seq
    ON orchestration_events (thread_id, sequence)
    WHERE thread_id IS NOT NULL;

CREATE INDEX idx_events_project_seq
    ON orchestration_events (project_id, sequence)
    WHERE project_id IS NOT NULL;

-- ============================================================================
-- 4. Authoritative Projections: Projects & Threads (rowid table for wide rows)
-- ============================================================================
CREATE TABLE projects (
    project_id       TEXT PRIMARY KEY NOT NULL,
    root_path        TEXT NOT NULL,
    display_name     TEXT NOT NULL,
    identity_hash    TEXT,
    last_sequence    INTEGER NOT NULL,
    created_at       INTEGER NOT NULL,
    updated_at       INTEGER NOT NULL,
    metadata_json    TEXT NOT NULL
) STRICT;

CREATE TABLE threads (
    thread_id                 TEXT PRIMARY KEY NOT NULL,
    project_id                TEXT NOT NULL REFERENCES projects(project_id),
    kind                      TEXT NOT NULL CHECK (kind IN ('root', 'subagent', 'forked')),
    status                    TEXT NOT NULL CHECK (status IN ('active', 'settled', 'archived', 'deleting', 'deleted')),
    parent_thread_id          TEXT REFERENCES threads(thread_id),
    parent_run_id             TEXT,
    root_thread_id            TEXT NOT NULL,
    delegation_depth          INTEGER NOT NULL CHECK (delegation_depth >= 0),
    active_run_id             TEXT,
    active_provider_thread_id TEXT,
    driver_kind               TEXT NOT NULL,
    provider_instance_id      TEXT NOT NULL,
    model                     TEXT NOT NULL,
    runtime_mode              TEXT NOT NULL CHECK (runtime_mode IN ('approval-required', 'auto-accept-edits', 'auto', 'full-access')),
    interaction_mode          TEXT NOT NULL CHECK (interaction_mode IN ('plan', 'default')),
    runtime_mode_ceiling      TEXT CHECK (runtime_mode_ceiling IS NULL OR runtime_mode_ceiling IN ('approval-required', 'auto-accept-edits', 'auto', 'full-access')),
    interaction_mode_ceiling  TEXT CHECK (interaction_mode_ceiling IS NULL OR interaction_mode_ceiling IN ('plan', 'default')),
    native_ref_strength       TEXT NOT NULL CHECK (native_ref_strength IN ('none', 'weak', 'strong')),
    work_state                TEXT NOT NULL CHECK (work_state IN ('idle', 'working', 'waiting_for_children', 'result_available')),
    stop_requested            INTEGER NOT NULL DEFAULT 0 CHECK (stop_requested IN (0, 1)),
    stop_epoch                INTEGER NOT NULL DEFAULT 0,
    usage_limit_resume_at     INTEGER,
    usage_limit_source_run_id TEXT,
    latest_turn_ordinal       INTEGER NOT NULL DEFAULT 0,
    compacted_through_run_id  TEXT,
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
    fork_run_ids_json         TEXT NOT NULL,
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
-- 5. Runs (Execution Units + 3-Lane Sparse Queue; rowid table for wide rows)
-- ============================================================================
CREATE TABLE runs (
    run_id                           TEXT PRIMARY KEY NOT NULL,
    thread_id                        TEXT NOT NULL REFERENCES threads(thread_id),
    ordinal                          INTEGER NOT NULL,
    status                           TEXT NOT NULL CHECK (status IN (
                                         'queued', 'starting', 'running',
                                         'completed', 'interrupted', 'failed', 'cancelled'
                                     )),
    queue_lane                       TEXT NOT NULL CHECK (queue_lane IN ('completion', 'notification', 'message')),
    queue_position                   INTEGER NOT NULL,
    queue_held                       INTEGER NOT NULL DEFAULT 0 CHECK (queue_held IN (0, 1)),
    user_authored                    INTEGER NOT NULL DEFAULT 0 CHECK (user_authored IN (0, 1)),
    delegated_task_id                TEXT,
    usage_limit_continuation_of_run_id TEXT,
    requested_at                     INTEGER NOT NULL,
    started_at                       INTEGER,
    ended_at                         INTEGER,
    active_attempt_id                TEXT,
    interrupt_requested              INTEGER NOT NULL DEFAULT 0 CHECK (interrupt_requested IN (0, 1)),
    interrupt_request_item_id        TEXT,
    process_loss_count               INTEGER NOT NULL DEFAULT 0,
    restart_resend_count             INTEGER NOT NULL DEFAULT 0,
    has_unclaimed_shutdown_resend    INTEGER NOT NULL DEFAULT 0 CHECK (has_unclaimed_shutdown_resend IN (0, 1)),
    created_at_stop_epoch            INTEGER NOT NULL DEFAULT 0,
    awaiting_checkpoint_capture      INTEGER NOT NULL DEFAULT 0 CHECK (awaiting_checkpoint_capture IN (0, 1)),
    last_sequence                    INTEGER NOT NULL,
    -- Variable-length / payload columns after hot columns:
    started_modes_json               TEXT,
    output_schema_json               TEXT,
    submitted_output_json            TEXT,
    completion_cohort_json           TEXT,
    stop_reason                      TEXT,
    failure_code                     TEXT,
    failure_message                  TEXT,
    payload_json                     TEXT NOT NULL
) STRICT;

-- Invariant: at most one live (starting | running) run per thread
CREATE UNIQUE INDEX ux_runs_active_per_thread
    ON runs (thread_id)
    WHERE status IN ('starting', 'running');

CREATE UNIQUE INDEX ux_runs_thread_ordinal
    ON runs (thread_id, ordinal);

-- Non-partial index so bsqlite trims `ORDER BY queue_position, requested_at, run_id LIMIT 1` cleanly:
CREATE INDEX idx_runs_queued_by_thread_lane
    ON runs (thread_id, status, queue_held, queue_lane, queue_position, requested_at, run_id);

-- ============================================================================
-- 6. Provider Threads & Provider Turn Attempts (Prompt-Dispatch & Delivery Proof)
-- ============================================================================
CREATE TABLE provider_threads (
    provider_thread_id   TEXT PRIMARY KEY NOT NULL,
    thread_id            TEXT NOT NULL REFERENCES threads(thread_id),
    driver_kind          TEXT NOT NULL,
    provider_instance_id TEXT NOT NULL,
    native_thread_ref    TEXT,
    native_ref_strength  TEXT NOT NULL CHECK (native_ref_strength IN ('none', 'weak', 'strong')),
    is_active_owner      INTEGER NOT NULL CHECK (is_active_owner IN (0, 1)),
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
    provider_turn_id      TEXT,
    status                TEXT NOT NULL CHECK (status IN (
                              'starting', 'running', 'completed', 'interrupted', 'failed', 'abandoned'
                          )),
    -- Committed with `synchronous = FULL` BEFORE prompt bytes cross to the provider:
    prompt_dispatched_at  INTEGER,
    -- Set to 1 ONLY when provider acknowledges turn receipt (`PromptAccepted`):
    prompt_accepted       INTEGER NOT NULL DEFAULT 0 CHECK (prompt_accepted IN (0, 1)),
    started_at            INTEGER NOT NULL,
    ended_at              INTEGER,
    input_tokens          INTEGER,
    output_tokens         INTEGER,
    cached_input_tokens   INTEGER,
    context_window_tokens INTEGER,
    context_used_tokens   INTEGER,
    native_turn_ref       TEXT,
    payload_json          TEXT NOT NULL
) STRICT;

CREATE UNIQUE INDEX ux_attempts_run_ordinal
    ON provider_turn_attempts (run_id, attempt_ordinal);

CREATE INDEX idx_attempts_thread_status
    ON provider_turn_attempts (thread_id, status, started_at);

-- ============================================================================
-- 7. Turn Items & Append-Only Streaming Chunks (O(chunk) flush, compact on finish)
-- ============================================================================
CREATE TABLE turn_items (
    item_id           TEXT PRIMARY KEY NOT NULL,
    thread_id         TEXT NOT NULL REFERENCES threads(thread_id),
    run_id            TEXT NOT NULL REFERENCES runs(run_id),
    attempt_id        TEXT,
    ordinal           INTEGER NOT NULL,
    kind              TEXT NOT NULL,   -- open enum (no CHECK)
    status            TEXT NOT NULL,   -- open enum (no CHECK)
    source_message_id TEXT,
    call_id           TEXT,
    created_at        INTEGER NOT NULL,
    updated_at        INTEGER NOT NULL,
    -- Large text/payload columns at the end (compacted from turn_item_chunks on finish):
    text_body         TEXT,
    payload_json      TEXT NOT NULL
) STRICT;

-- Append-only streaming chunks avoid quadratic rewrites of turn_items.text_body.
-- On item completion/finalization, chunks concatenate into turn_items.text_body and are deleted.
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

-- ============================================================================
-- 8. Delegated Tasks & Parent-Run Cohorts (supports follow-up tasks on child thread)
-- ============================================================================
CREATE TABLE delegated_tasks (
    task_id                TEXT PRIMARY KEY NOT NULL,
    parent_thread_id       TEXT NOT NULL REFERENCES threads(thread_id),
    parent_run_id          TEXT NOT NULL REFERENCES runs(run_id),
    child_thread_id        TEXT NOT NULL REFERENCES threads(thread_id),
    child_run_id           TEXT,
    spawn_group_id         TEXT,
    client_request_id      TEXT,
    role                   TEXT NOT NULL,
    mode                   TEXT NOT NULL CHECK (mode IN ('async', 'wait')),
    completion_wake        TEXT NOT NULL CHECK (completion_wake IN ('settled_only', 'always')),
    status                 TEXT NOT NULL CHECK (status IN (
                               'pending', 'running', 'waiting_for_input', 'completed', 'failed', 'cancelled'
                           )),
    completion_delivery    TEXT NOT NULL CHECK (completion_delivery IN (
                               'pending', 'claimed', 'delivered', 'acknowledged', 'disposed'
                           )),
    delivery_generation    INTEGER,
    delivery_retry_count   INTEGER NOT NULL DEFAULT 0,
    created_at             INTEGER NOT NULL,
    updated_at             INTEGER NOT NULL,
    ended_at               INTEGER,
    -- Large summary / structured output columns last:
    result_summary         TEXT,
    structured_output_json TEXT,
    error_message          TEXT,
    payload_json           TEXT NOT NULL
) STRICT;

CREATE INDEX idx_delegated_child_thread
    ON delegated_tasks (child_thread_id, created_at, task_id);

CREATE INDEX idx_delegated_parent_run
    ON delegated_tasks (parent_run_id, status, completion_delivery, task_id);

CREATE INDEX idx_delegated_parent_thread_live
    ON delegated_tasks (parent_thread_id, status, task_id)
    WHERE status IN ('pending', 'running', 'waiting_for_input');

CREATE INDEX idx_delegated_spawn_group
    ON delegated_tasks (spawn_group_id, task_id)
    WHERE spawn_group_id IS NOT NULL;

-- ============================================================================
-- 9. Runtime Requests (Approvals, Questions, Elicitations, Secrets)
-- ============================================================================
CREATE TABLE runtime_requests (
    request_id              TEXT PRIMARY KEY NOT NULL,
    thread_id               TEXT NOT NULL REFERENCES threads(thread_id),
    run_id                  TEXT NOT NULL REFERENCES runs(run_id),
    attempt_id              TEXT NOT NULL REFERENCES provider_turn_attempts(attempt_id),
    kind                    TEXT NOT NULL CHECK (kind IN ('approval', 'user_question', 'elicitation', 'secret_request')),
    status                  TEXT NOT NULL CHECK (status IN ('pending', 'answered', 'cancelled', 'expired')),
    response_mode           TEXT NOT NULL DEFAULT 'live' CHECK (response_mode IN ('live', 'message', 'not_resumable')),
    escalated_to_thread_id  TEXT REFERENCES threads(thread_id),
    escalated_from_task_id  TEXT REFERENCES delegated_tasks(task_id),
    asking_runtime_mode     TEXT NOT NULL CHECK (asking_runtime_mode IN ('approval-required', 'auto-accept-edits', 'auto', 'full-access')),
    asking_interaction_mode TEXT NOT NULL CHECK (asking_interaction_mode IN ('plan', 'default')),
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

-- ============================================================================
-- 10. 4-Lane Transactional Effect Outbox + Pre-Filtered Runnable Heads
-- ============================================================================
CREATE TABLE effect_outbox (
    effect_id              TEXT PRIMARY KEY NOT NULL,
    seq_order              INTEGER NOT NULL UNIQUE,
    lane                   TEXT NOT NULL CHECK (lane IN ('control', 'turns', 'titles', 'housekeeping')),
    admission_class        TEXT NOT NULL DEFAULT 'other' CHECK (admission_class IN (
                               'interrupt', 'foreground', 'delegate', 'other'
                           )),
    kind                   TEXT NOT NULL,   -- open enum (no CHECK; unknown kinds fail cleanly on claim)
    status                 TEXT NOT NULL CHECK (status IN ('pending', 'running', 'completed', 'failed', 'cancelled')),
    thread_id              TEXT,
    run_id                 TEXT,
    attempt_id             TEXT,
    -- Promoted admission, bypass, quota, & ambiguous-claim recovery columns (NEVER json_extract):
    provider_instance_id   TEXT,
    model                  TEXT,
    restore_files          INTEGER NOT NULL DEFAULT 1 CHECK (restore_files IN (0, 1)),
    deleted_thread_cleanup INTEGER NOT NULL DEFAULT 0 CHECK (deleted_thread_cleanup IN (0, 1)),
    claim_token            TEXT,
    dedupe_key             TEXT,
    priority               INTEGER NOT NULL DEFAULT 0,
    attempt_count          INTEGER NOT NULL DEFAULT 0,
    max_attempts           INTEGER NOT NULL DEFAULT 5,
    available_at           INTEGER NOT NULL,
    claimed_at             INTEGER,
    completed_at           INTEGER,
    created_at             INTEGER NOT NULL,
    -- Large error / payload columns placed last:
    last_error             TEXT,
    payload_json           TEXT NOT NULL
) STRICT;

-- Materialized runnable heads maintained atomically by StoreWriter:
--   - Thread-scoped effects (`thread_id IS NOT NULL`): recomputed for `thread_id` whenever an
--     effect on that thread is enqueued, claimed, retried, completed, failed, or cancelled.
--     Contains ONLY `status = 'pending'` effects whose causal blockers (ALL `running` rows and
--     earlier `pending` rows on the same thread) satisfy `can_bypass`.
--   - Threadless effects (`thread_id IS NULL`, e.g. `EventLogPrune` / global maintenance):
--     have no per-thread causal blockers, so they enter `effect_runnable_heads` immediately on
--     enqueue (`admission_class = 'other'`, `thread_id = NULL`), are deleted directly by
--     `effect_id` on claim/cancel/settle, and re-inserted on retry (S6-9).
-- Because `idx_effect_runnable_heads_claim` is non-partial, bsqlite trims `ORDER BY ... LIMIT`
-- in O(log N) per `(lane, admission_class, deleted_thread_cleanup)` without scanning blocked
-- threads or hitting MAX_INDEX_IDS even with 50k+ pending rows.
CREATE TABLE effect_runnable_heads (
    effect_id              TEXT PRIMARY KEY NOT NULL REFERENCES effect_outbox(effect_id),
    lane                   TEXT NOT NULL CHECK (lane IN ('control', 'turns', 'titles', 'housekeeping')),
    admission_class        TEXT NOT NULL CHECK (admission_class IN (
                               'interrupt', 'foreground', 'delegate', 'other'
                           )),
    deleted_thread_cleanup INTEGER NOT NULL DEFAULT 0 CHECK (deleted_thread_cleanup IN (0, 1)),
    available_at           INTEGER NOT NULL,
    priority               INTEGER NOT NULL DEFAULT 0,
    seq_order              INTEGER NOT NULL,
    thread_id              TEXT,
    provider_instance_id   TEXT,
    model                  TEXT
) STRICT, WITHOUT ROWID;

-- Non-partial covering claim index (`all_stripped = true`, exact B-tree order trim per class, B8):
CREATE INDEX idx_effect_runnable_heads_claim
    ON effect_runnable_heads (
        lane, admission_class, deleted_thread_cleanup, available_at, priority DESC, seq_order
    );

CREATE INDEX idx_effect_runnable_heads_thread
    ON effect_runnable_heads (thread_id)
    WHERE thread_id IS NOT NULL;

-- Fast lookup of ALL unsettled (`pending` + `running`) rows for a thread when recomputing runnable heads:
CREATE INDEX idx_effect_outbox_thread_unsettled
    ON effect_outbox (
        thread_id, seq_order, kind, status, admission_class, restore_files,
        deleted_thread_cleanup, available_at, priority
    )
    WHERE thread_id IS NOT NULL AND status IN ('pending', 'running');

-- Fast ambiguous-COMMIT recovery lookup for `ClaimEffects` by per-call `claim_token` (S6-1):
CREATE INDEX idx_effect_outbox_claim_token
    ON effect_outbox (claim_token)
    WHERE claim_token IS NOT NULL AND status = 'running';

-- Unsettled deduplication guard (conflict target MUST match predicate verbatim):
CREATE UNIQUE INDEX ux_effect_outbox_dedupe_unsettled
    ON effect_outbox (dedupe_key)
    WHERE dedupe_key IS NOT NULL AND status IN ('pending', 'running');

-- ============================================================================
-- 11. Context Handoffs, Checkpoints & Pending Settle Scripts
-- ============================================================================
CREATE TABLE context_handoffs (
    handoff_id         TEXT PRIMARY KEY NOT NULL,
    thread_id          TEXT NOT NULL REFERENCES threads(thread_id),
    run_id             TEXT NOT NULL REFERENCES runs(run_id),
    target_provider_id TEXT NOT NULL,
    status             TEXT NOT NULL CHECK (status IN ('pending', 'injected', 'consumed', 'restored', 'abandoned')),
    created_at         INTEGER NOT NULL,
    updated_at         INTEGER NOT NULL,
    summary_text       TEXT NOT NULL,
    payload_json       TEXT NOT NULL
) STRICT;

CREATE INDEX idx_handoffs_thread_pending
    ON context_handoffs (thread_id, created_at)
    WHERE status IN ('pending', 'injected');

CREATE TABLE checkpoints (
    checkpoint_id     TEXT PRIMARY KEY NOT NULL,
    thread_id         TEXT NOT NULL REFERENCES threads(thread_id),
    run_id            TEXT NOT NULL REFERENCES runs(run_id),
    phase             TEXT NOT NULL CHECK (phase IN ('baseline', 'post_turn')),
    provider_kind     TEXT NOT NULL,   -- open enum (no CHECK)
    external_ref      TEXT NOT NULL,
    pinned            INTEGER NOT NULL DEFAULT 0 CHECK (pinned IN (0, 1)),
    created_at        INTEGER NOT NULL,
    metadata_json     TEXT NOT NULL
) STRICT;

CREATE INDEX idx_checkpoints_thread_run
    ON checkpoints (thread_id, run_id, phase);

CREATE TABLE pending_settle_scripts (
    script_id        TEXT PRIMARY KEY NOT NULL,
    thread_id        TEXT NOT NULL REFERENCES threads(thread_id),
    project_id       TEXT NOT NULL REFERENCES projects(project_id),
    workspace_root   TEXT NOT NULL,
    isolation_ref    TEXT,
    status           TEXT NOT NULL CHECK (status IN ('pending', 'running', 'completed', 'failed', 'cancelled')),
    attempt_count    INTEGER NOT NULL DEFAULT 0,
    available_at     INTEGER NOT NULL,
    created_at       INTEGER NOT NULL,
    updated_at       INTEGER NOT NULL,
    script_json      TEXT NOT NULL,
    last_error       TEXT
) STRICT;

CREATE INDEX idx_pending_settle_due
    ON pending_settle_scripts (status, available_at, created_at)
    WHERE status = 'pending';

-- ============================================================================
-- 12. Contentless FTS5 Thread Search Index (Zero Triggers; bsqlite-Valid DDL)
-- ============================================================================
-- bsqlite rejects FTS5 `UNINDEXED` (`fts5/fts5.blood:717`) and contentless FTS5 does not
-- store column text. `thread_search_docs` maps integer FTS `rowid` (`doc_id`) <-> `thread_id`.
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
    tokenize='unicode61 remove_diacritics 2'
);
```

### 4.3 Canonical Hot-Path Query Contracts (`bsqlite`-Verified)

Hot bounded-`LIMIT` claim and queue-pop queries use **non-partial** indexes so `bsqlite` sets `all_stripped = true` and trims in O(log N). Partial-index queries always specify **`INDEXED BY <idx_name>`** with syntactically implied top-level `WHERE` conjuncts:

```sql
-- 1a. Claim runnable effect heads per `(lane, admission_class, deleted_thread_cleanup)` in reserve order (B8).
-- Non-partial index -> O(log N) trimmed LIMIT even with 50k pending rows; loads routing columns only.
-- First page (page_cursor = None):
SELECT effect_id, provider_instance_id, model, available_at, priority, seq_order
FROM effect_runnable_heads
WHERE lane = ?1
  AND admission_class = ?2
  AND deleted_thread_cleanup = ?3
  AND available_at <= ?4
ORDER BY available_at ASC, priority DESC, seq_order ASC
LIMIT ?5;

-- 1a-next. Keyset continuation page when `quota_filter` skips blocked `(provider_instance_id, model)` rows
-- (explicit upper bound: MAX_QUOTA_SCAN_PAGES = 16 pages x 32 rows = max 512 rows scanned per claim tick):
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

-- 1b. Fetch claimed effect payload by PK after claim transition (`status = 'running', claim_token = ?`):
SELECT effect_id, seq_order, lane, admission_class, kind, status, thread_id, run_id, attempt_id,
       provider_instance_id, model, restore_files, deleted_thread_cleanup,
       attempt_count, max_attempts, payload_json
FROM effect_outbox
WHERE effect_id = ?1;

-- 2. Recompute runnable heads for thread_id = ?1: loads ALL unsettled rows (`pending` + `running`,
-- regardless of seq_order so later `running` bypasses are visible to earlier `pending` rows).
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

-- 4. Next usage-limit auto-resume due timestamp (feeds DueHint scheduler):
SELECT thread_id, usage_limit_resume_at
FROM threads INDEXED BY idx_threads_usage_limit_due
WHERE usage_limit_resume_at IS NOT NULL
  AND status = 'active'
ORDER BY usage_limit_resume_at ASC, thread_id ASC
LIMIT 1;

-- 5. FTS5 search joining contentless rowid back through thread_search_docs (AND-only MATCH):
SELECT d.thread_id
FROM thread_search_fts f
JOIN thread_search_docs d ON d.doc_id = f.rowid
WHERE thread_search_fts MATCH ?1
LIMIT ?2;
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
    /// Precondition: `writeIfRunCurrent(run_id, attempt_id)` && `prompt_dispatched_at IS NOT NULL`.
    /// Sets `prompt_accepted = 1`, `provider_turn_id`, optional `native_turn_ref`, `runs.status = 'running'`,
    /// consumes any `injected` `context_handoffs` row (`status = 'consumed'`), and moves any `Claimed`
    /// cohort wake tasks for this run from `Claimed -> Delivered`.
    RecordPromptAccepted {
        thread_id: ThreadId,
        run_id: RunId,
        attempt_id: AttemptId,
        provider_turn_id: ProviderTurnId,
        native_turn_ref: Option<str>,
    },
    /// Precondition: `writeIfRunCurrent(run_id, attempt_id)`. Appends O(chunk) row into `turn_item_chunks`.
    AppendTextDelta {
        thread_id: ThreadId,
        run_id: RunId,
        attempt_id: AttemptId,
        item_id: TurnItemId,
        kind: TurnItemKind,
        redacted_chunk: str,
    },
    /// Precondition: `writeIfRunCurrent(run_id, attempt_id)`. Inserts/updates `ToolCall` / `ToolResult` item.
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
    /// Precondition: `writeIfRunCurrent(run_id, attempt_id)`. Persists `runtime_requests` snapshotting `asking_started_modes`.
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
    /// Precondition: `keepNewerContextUsage` (monotonic token counters).
    RecordUsageSnapshot {
        thread_id: ThreadId,
        run_id: RunId,
        attempt_id: AttemptId,
        input_tokens: i64,
        output_tokens: i64,
        cached_input_tokens: i64,
        context_window_tokens: Option<i64>,
        context_used_tokens: Option<i64>,
    },
    /// Precondition: `writeIfRunCurrent(run_id, attempt_id)`.
    /// Ends run cleanly (`status = 'interrupted', stop_reason = 'usage_limited'`), sets
    /// `threads.usage_limit_resume_at = resume_at_ms`, `usage_limit_source_run_id = run_id`,
    /// keeps `work_state = Working` (B6).
    RecordUsageLimitHint {
        thread_id: ThreadId,
        run_id: RunId,
        attempt_id: AttemptId,
        resume_at_ms: i64,
        reason: str,
    },
    /// Precondition: `writeIfRunCurrent(run_id, attempt_id)` (single-shot finalization).
    /// Compacts `turn_item_chunks -> turn_items.text_body`, cancels pending steers/requests
    /// (`guardPendingRequestCancellations`), sets attempt & run terminal status, restores
    /// unconsumed handoffs, enqueues `CheckpointCapture` (setting `awaiting_checkpoint_capture = 1`
    /// when applicable), recomputes `threads.work_state`, and moves `Delivered -> Acknowledged`
    /// on completed cohort wake tasks.
    FinalizeRun {
        thread_id: ThreadId,
        run_id: RunId,
        attempt_id: AttemptId,
        terminal_status: RunStatus,
        stop_reason: Option<str>,
        failure_code: Option<str>,
        failure_message: Option<str>,
        /// When true (e.g. `OutcomeUnknown` / `TransportClosed` post-dispatch without strong ref),
        /// transitions `Starting -> Queued (queue_held = 1)` instead of `Failed`.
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
    /// Domain payload for `CheckpointCapture` success: inserts `checkpoints`, clears `awaiting_checkpoint_capture = 0`, drains queue.
    CheckpointCaptured {
        run_id: RunId,
        checkpoint: CheckpointRef,
        phase: str,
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
    pub cancelled_process_bound: u64,
    pub requeued_replay_safe: u64,
    pub expired_ephemeral_requests: u64,
    pub downgraded_user_questions: u64,
    pub upgraded_wait_tasks: u64,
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
    /// Deletes `completed`/`cancelled` outbox rows older than cutoff (FK-safe: deletes heads first; NEVER prunes `failed`).
    PruneSettledOutbox { completed_before_ms: EpochMs },
    /// Clamps delayed `available_at` after backward wall-clock jump (P2-12).
    RescheduleAfterClockSetback { max_backoff_ms: i64 },
    /// Persists `orch_meta.last_clean_shutdown_at` and marks never-dispatched user runs `has_unclaimed_shutdown_resend = 1`.
    RecordCleanShutdown,
    /// Executes FK-safe full purge of a `Deleted` thread whose cleanup effects succeeded (S6-12).
    PurgeDeletedThread { thread_id: ThreadId },
}

/// Result of `WriteReq.RunMaintenance` (B10).
@derive(Eq, Show)
pub enum MaintenanceResult {
    WalCheckpointed { frames_before: i64, frames_after: i64 },
    EventsPruned { deleted_rows: u64, pruned_through: Sequence },
    OutboxPruned { deleted_rows: u64 },
    ClockSetbackClamped { updated_rows: u64 },
    CleanShutdownRecorded { marked_resend_runs: u64 },
    ThreadPurged { thread_id: ThreadId },
}

/// Closed read query set for `StoreReaderPool` (and `WriteReq.ReadOnWriter` in `:memory:` tests, B10).
@derive(Eq, Show)
pub enum StoreReadReq {
    GetThreadSnapshot { thread_id: ThreadId, max_items: u32 },
    GetRun { run_id: RunId },
    GetTask { task_id: TaskId },
    ListPendingRequests { thread_id: ThreadId, include_descendants: bool },
    GetReceipt { command_id: CommandId },
    SearchThreads { fts_query: str, limit: u32 },
    NextDueTimestamp,
    EventsSince { after_sequence: Sequence, limit: u32 },
}

/// Closed read response union matching `StoreReadReq` (B10).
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
    Run(Option<RunProjection>),
    Task(Option<DelegatedTaskProjection>),
    PendingRequests(Vec<RuntimeRequestProjection>),
    Receipt(Option<CommandReceipt>),
    SearchResults(Vec<ThreadId>),
    NextDue(Option<EpochMs>),
    Events {
        pruned_through: Sequence,
        events: Vec<DomainEvent>,
    },
}

/// Closed request union for the single-owner `StoreWriter` task (zero capturing closures, B10).
/// Every write path in the orchestrator maps 1-to-1 to a variant below (or a `ProviderBatchUnit`
/// / `EffectSettlement` carried inside one) with explicit SQLite CAS preconditions.
pub enum WriteReq {
    /// Under-lock command execution: (1) receipt lookup + semantic `payload_hash` check,
    /// (2) `AuthContext`/mode/ceiling/fan-out/stop/isolation-kind/schema gates (using
    /// `registered_isolation_kinds` passed into `StoreWriter` as data, S6-7), (3) 5-artifact atomic TX.
    CommitCommand {
        caller: AuthContext,
        cmd: Command,
        payload_hash: str,
        now_ms: EpochMs,
        reply: std.sync.Sink<Result<CommitOutcome, StoreError>>,
    },
    /// Durable prompt-dispatch barrier executed under `PRAGMA synchronous = FULL`
    /// strictly BEFORE prompt bytes are written to the provider transport.
    /// Precondition: `run.status == Starting && run.queue_held == 0 && run.active_attempt_id == Some(attempt_id)`.
    RecordPromptDispatched {
        attempt_id: AttemptId,
        run_id: RunId,
        now_ms: EpochMs,
        reply: std.sync.Sink<Result<(), StoreError>>,
    },
    /// Coalesced provider streaming/attempt/tool/usage/finalization batch (up to 64 units, rolling SAVEPOINT per unit).
    CommitProviderBatch {
        units: Vec<ProviderBatchUnit>,
        now_ms: EpochMs,
        reply: std.sync.Sink<Result<Vec<ProviderBatchUnitResult>, StoreError>>,
    },
    /// Outbox claim from `effect_runnable_heads` per `admission_class` in reserve order (B8) + head refresh.
    /// Stamps unique `claim_token` on claimed rows so ambiguous `COMMIT` recovery never strands `running` rows (S6-1).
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
    /// Settle an executed effect (`Completed` | `CheckpointCaptured` | `ThreadTitleGenerated` | `Retry` | `Failed`),
    /// verifying DB row is still `running`, executing atomic domain settlement, refreshing `effect_runnable_heads`,
    /// and returning `woken_lanes` for any newly unblocked heads (S6-10).
    SettleEffect {
        effect_id: EffectId,
        outcome: EffectSettlement,
        now_ms: EpochMs,
        reply: std.sync.Sink<Result<SettleEffectResult, StoreError>>,
    },
    /// Cohort claim (3 rules, §6.3): claims `Pending` terminal child task(s) into parent cohort delivery
    /// (new generation or append to queued wake) and enqueues/updates `QueueLane.Completion` wake run.
    /// Precondition: parent cohort `disposition == Open` and child `work_state == ResultAvailable`.
    RecordCohortClaim {
        parent_thread_id: ThreadId,
        parent_run_id: RunId,
        task_ids: Vec<TaskId>,
        wake_run_id: RunId,
        wake_message_id: MessageId,
        now_ms: EpochMs,
        reply: std.sync.Sink<Result<Vec<DomainEvent>, StoreError>>,
    },
    /// Inline `mode: "wait"` acknowledgement (B4): commits `Pending -> Acknowledged` with generation check
    /// before returning inline to caller. Precondition: `completion_delivery == Pending`; losing race to
    /// cohort claim returns `Ok(false)` without mutating `Claimed`/`Delivered`.
    AcknowledgeWaitTask {
        task_id: TaskId,
        expected_generation: Option<i64>,
        now_ms: EpochMs,
        reply: std.sync.Sink<Result<bool, StoreError>>,
    },
    /// Cohort wake failure/unread-steer recovery (§6.3): reverts `Claimed -> Pending` matching
    /// `delivery_generation` and increments `delivery_retry_count` (or `-> Disposed` after 3 retries).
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
    /// Precondition: `request.kind == UserQuestion && request.status == Pending`.
    EscalateUserQuestion {
        parent_thread_id: ThreadId,
        task_id: TaskId,
        request_id: RequestId,
        now_ms: EpochMs,
        reply: std.sync.Sink<Result<Vec<DomainEvent>, StoreError>>,
    },
    /// Due usage-limit auto-resume dispatch (§8.2): verifies `status == Active && !stop_requested &&
    /// usage_limit_resume_at <= now_ms`, atomically clears `usage_limit_resume_at = NULL`, and enqueues
    /// linked continuation run (`QueueLane.Notification`, `queue_held = 0`) so `work_state` stays `Working` (B6).
    DispatchDueUsageLimit {
        thread_id: ThreadId,
        continuation_run_id: RunId,
        now_ms: EpochMs,
        reply: std.sync.Sink<Result<Vec<DomainEvent>, StoreError>>,
    },
    /// Reserve-before-read compaction Phase 1 (§8.4): reserves cut-point under thread lock if idle.
    ReserveCompaction {
        thread_id: ThreadId,
        through_run_id: RunId,
        now_ms: EpochMs,
        reply: std.sync.Sink<Result<bool, StoreError>>,
    },
    /// Reserve-before-read compaction Phase 2 (§8.4): CAS commits `compacted_through_run_id` + `CompactionBoundary`.
    CommitCompaction {
        thread_id: ThreadId,
        through_run_id: RunId,
        boundary_item_id: TurnItemId,
        summary_text: str,
        now_ms: EpochMs,
        reply: std.sync.Sink<Result<Vec<DomainEvent>, StoreError>>,
    },
    /// Two-phase crash-safe context handoff ledger (§8.4): `Pending -> Injected | Restored | Abandoned`.
    /// (`Injected -> Consumed` commits atomically inside `ProviderBatchUnit.RecordPromptAccepted`.)
    TransitionHandoff {
        handoff_id: HandoffId,
        thread_id: ThreadId,
        run_id: RunId,
        target_provider_id: ProviderInstanceId,
        from_status: Option<str>,
        to_status: str,
        summary_text: Option<str>,
        now_ms: EpochMs,
        reply: std.sync.Sink<Result<Vec<DomainEvent>, StoreError>>,
    },
    /// Startup ordered recovery step (process-loss split, wait upgrades, unaccepted/running triage, two-way assertion).
    RunStartupRecovery {
        now_ms: EpochMs,
        reply: std.sync.Sink<Result<StartupRecoveryReport, StoreError>>,
    },
    /// Housekeeping maintenance: WAL checkpoint, event pruning, clock-setback clamp, settled-outbox prune, thread purge.
    RunMaintenance {
        op: MaintenanceOp,
        now_ms: EpochMs,
        reply: std.sync.Sink<Result<MaintenanceResult, StoreError>>,
    },
    /// In-memory test profile only (`open_memory`): serves read queries on the writer handle.
    ReadOnWriter {
        query: StoreReadReq,
        reply: std.sync.Sink<Result<StoreReadResp, StoreError>>,
    },
}
```

**Canonical `payload_hash` Rule (P2-15):**
`payload_hash` is computed as SHA-256 over the canonical JSON encoding of **caller-supplied semantic fields ONLY**—explicitly **excluding freshly generated output IDs** (`task_id`, `child_thread_id`, `child_run_id`, and generated `run_id` on `SubmitMessage`/`CreateThread`). Consequently, when a caller retries `delegate_task` with the same `client_request_id` and identical semantic inputs (even if the retry generated fresh candidate `task_id` / `child_thread_id` / `child_run_id` values), `payload_hash` matches the stored receipt and `CommitCommand` returns `CommitOutcome.Duplicate` with the original persisted `TaskId` and `child_thread_id` rather than a false `Conflict`. Conversely, changing any semantic field (prompt, role, mode, isolation, target model, output schema) changes `payload_hash` and returns `CommitOutcome.Conflict`.

**Layering of Registered Extension Kinds (S6-7):**
`StoreWriter` lives in `orch.store` (below `orch.runtime`) and must **never** call up into `IsolationProvider` or `CheckpointProvider`. Instead, `StoreWriter` receives `registered_isolation_kinds: Vec<IsolationKind>` and `registered_checkpoint_kinds: Vec<CheckpointProviderKind>` as plain `orch.core` data in `OrchestratorConfig` at startup so under-lock validation stays strictly inside `orch.store`.

**Exact `CommitCommand` Execution Sequence (Strictly Under Thread Lock):**
1. **Receipt Lookup FIRST (`T3/Orchestrator.ts:20610-20625`):**
   Query `command_receipts` by `command_id` **before** running mode/fan-out/question/stop gates.
   - If a receipt exists and `existing.payload_hash == incoming.payload_hash` → immediately return `CommitOutcome.Duplicate { existing }` (so retrying an already-accepted `delegate_task` never fails if the fan-out cap is now full or mode narrowed).
   - If a receipt exists and `existing.payload_hash != incoming.payload_hash` → return `CommitOutcome.Conflict` (refusing conflicting reuse of a `client_request_id`).
2. **Under-Lock Authorization & Domain Gates (`AuthContext`, Mode Ceilings, Depth/Fan-Out, Stop Marks, Schema Validation):**
   Validate `caller: AuthContext`, mode narrowing, stop marks on caller/ancestors, `registered_isolation_kinds` / `registered_checkpoint_kinds`, and `output_schema_json` keyword/cycle/size limits. For `SubmitMessage`, tracked follow-up `DelegateTask { reuse_child_thread_id }`, or `ReleaseHeldRun` when **no ancestor** has `stop_requested = 1`, clear `threads.stop_requested = 0` and record `runs.created_at_stop_epoch = threads.stop_epoch` in the commit TX (B7). If any gate refuses, return `CommitOutcome.RejectedWithoutReceipt` without writing a receipt.
3. **5-Artifact Atomic Transaction (`db.transaction_immediate`):**
   - **3a. Reserve Receipt:**
     ```sql
     INSERT INTO command_receipts (
         command_id, command_type, thread_id, payload_hash, status, result_sequence, created_at
     ) VALUES (?1, ?2, ?3, ?4, 'accepted', 0, ?5)
     ON CONFLICT(command_id) DO NOTHING
     RETURNING command_id;
     ```
     Executed via `Database.returning_params` (drains to `.Done` + finishes). If 0 rows returned (concurrent race), roll back and re-read receipt.
   - **3b. CAS Precondition & Stored-State-Wins Reads:**
     Execute `writeIfRunCurrent` / `writeIfProviderThreadOwner` / `guardPendingRequestCancellations` / `keepRecordedAnswer` / `keepNewerContextUsage` / `updateDelegatedCompletionOnly`.
   - **3c. Append Domain Events:**
     Insert each `DomainEvent` into `orchestration_events` (`RETURNING sequence` via `returning_params`), capturing `last_sequence`.
   - **3d. Mutate Authoritative Projections & Search Index (`orch.store.projections`):**
     Update `threads` (including `work_state`, `stop_requested`/`stop_epoch`, and `latest_turn_ordinal`), `runs`, `provider_threads`, `provider_turn_attempts`, `turn_items`/`turn_item_chunks`, `delegated_tasks`, `runtime_requests`, `context_handoffs`, `checkpoints`, and when title/summary changes: ensure a `thread_search_docs(doc_id, thread_id)` row exists, delete the prior `thread_search_fts` row at `rowid = doc_id`, and insert the updated tokenized row at `rowid = doc_id`.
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
  | `RecordPromptDispatched` | Re-read `provider_turn_attempts.prompt_dispatched_at` by `attempt_id`. Non-null → durable (`Ok(())`); null → return `StoreError` (safe to abort before writing bytes to provider). |
  | `CommitProviderBatch` | Re-read each unit's target row (`attempt_id`, `turn_item_chunks`, `run.status`, `request_id`) and report `Applied` vs `Failed` per unit so caller never double-applies. |
  | `ClaimEffects` | Query `effect_outbox INDEXED BY idx_effect_outbox_claim_token WHERE claim_token = ?1 AND status = 'running'`. If rows exist, the claim **became durable** — return those claimed `EffectOutboxEntry` rows directly to the calling worker so zero rows are ever stranded in `running` without an owner! If 0 rows exist → return `StoreError`. |
  | `SettleEffect` | Re-read `effect_outbox.status` by `effect_id`. If already settled (`completed`/`failed`/`cancelled`) or `pending` with matching `attempt_count`/`available_at`, recompute `woken_lanes` and return `Settled`; if still `running`, return `StoreError` so worker retries settlement. |
  | `RecordCohortClaim`, `AcknowledgeWaitTask`, `RevertCohortClaim`, `UpgradeCompletionWake`, `EscalateUserQuestion`, `DispatchDueUsageLimit`, `ReserveCompaction`, `CommitCompaction`, `TransitionHandoff` | Re-read target primary-key row (`delegated_tasks`, `runs`, `runtime_requests`, `threads`, `context_handoffs`) to check whether the target state/generation/timestamp is already durable; return idempotent success if durable, else `StoreError`. |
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
   - **`failed` outbox rows are never auto-pruned** (`EffectOutbox.ts:1075-1129`, `storageCleanup.ts:2212-2218`): outbox maintenance prunes only `status IN ('completed', 'cancelled') AND completed_at < ?cutoff`, preserving `failed` cleanup guards indefinitely until explicitly retried or operator-cleared.
   - **Mandatory FK-Safe Deletion Order (`PRAGMA foreign_keys = ON`):**
     - `PruneSettledOutbox` MUST delete from `effect_runnable_heads` **first** (`DELETE FROM effect_runnable_heads WHERE effect_id IN (...)`) before deleting from `effect_outbox` (`DELETE FROM effect_outbox WHERE status IN ('completed', 'cancelled') AND completed_at < ?cutoff`), otherwise `effect_runnable_heads.effect_id REFERENCES effect_outbox(effect_id)` rejects the delete.
     - `PurgeDeletedThread` deletes strictly in child-before-parent FK order inside one transaction (processing descendant threads bottom-up, deepest `delegation_depth` first, target thread last):
       1. `effect_runnable_heads` (for `thread_id`) → `effect_outbox` (for `thread_id`)
       2. `turn_item_chunks` (joining `turn_items.thread_id`) → `turn_items`
       3. `runtime_requests` → `delegated_tasks` (where `child_thread_id = ? OR parent_thread_id = ?`)
       4. `provider_turn_attempts` → `provider_threads`
       5. `context_handoffs`, `checkpoints`, `pending_settle_scripts`, contentless `thread_search_fts` delete by `doc_id` → `thread_search_docs`
       6. `runs` → `command_receipts` → `threads`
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

### 4.6 Linear `Database` / `Statement` Topology & Unified WAL Policy

- **Connection Topology (File-Backed vs `:memory:` Profile):**
  - **File-backed (production & file-backed WAL tests):** **1 RW `bsqlite.Database`** (`Database.open_writer_with_key(path, scratch, sip_key)`) owned solely by `StoreWriter`, plus **N (default 4) RO `bsqlite.Database`** connections (`Database.open_with_key(path, sip_key)`) in `StoreReaderPool` for snapshots, history paging, and read queries.
  - **In-memory VM test profile (`open_memory_rw_with_key(fixed_sip_key)`):** Because each `:memory:` `bsqlite` connection is strictly private (`bsqlite/memory.blood:41-70`), `StoreReaderPool` routes read requests through `StoreWriter` (`WriteReq.ReadOnWriter`) rather than opening separate empty `:memory:` handles. Multi-connection reader-pool snapshot isolation and WAL checkpointing are verified in a dedicated **file-backed host-`Fs` test suite** (§10.1); WAL over `std.sys.MemFs` is explicitly unverified and not relied upon.
- **Unified WAL Checkpoint Policy (262,144-frame cap):**
  1. On RW open, execute **`PRAGMA wal_autocheckpoint = 0`** to disable `bsqlite`'s built-in 1,000-frame in-commit checkpoint (`storage/wal_write/checkpoint.blood:541`) so hot write commits stay predictable and never stall on checkpoint I/O.
  2. Housekeeping schedules `PRAGMA wal_checkpoint(PASSIVE)` on `StoreWriter` every **256 write commits**, OR when `wal_frames >= 4_096`, OR after `30 s` idle.
  3. Emergency backstop: if `wal_frames >= 65_536` (25% of `bsqlite`'s 262,144-frame `Error.ResourceLimit` cap), `StoreReaderPool` installs a **fresh one-shot `std.sync.WaitFlag`** under the pool mutex to pause new read checkouts, waits for active readers to finish (`<= 50 ms`), runs `PRAGMA wal_checkpoint(FULL)` followed by `PRAGMA wal_checkpoint(TRUNCATE)`, then notifies and drops that epoch's `WaitFlag`.
- **Durability Summary (`PRAGMA synchronous`):**
  - Default steady-state mode: `PRAGMA synchronous = NORMAL` (process crashes lose zero committed transactions; sudden OS power loss can roll back recent uncheckpointed WAL frames).
  - Prompt-dispatch barrier (`WriteReq.RecordPromptDispatched`): switches `PRAGMA synchronous = FULL`, commits `prompt_dispatched_at` atomically (flushing the WAL frame via `fdatasync`), and restores `PRAGMA synchronous = NORMAL` (unless `strict_durability = true`, which keeps `FULL` for all commits).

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
    pub db_path: Option<str>,          // None = :memory: test profile
    pub strict_durability: bool,       // true = keep PRAGMA synchronous = FULL always
    pub reader_pool_size: u32,         // default 4 (ignored for :memory:)
    pub shutdown_grace_ms: u64,        // default 5_000
    pub max_delegation_depth: u32,     // default 4
    pub max_children_per_parent: u32,  // default 32
    pub max_descendants_per_root: u32, // default 64
    pub compaction_threshold_pct: u8,  // default 80
    pub registered_isolation_kinds: Vec<IsolationKind>,
    pub registered_checkpoint_kinds: Vec<CheckpointProviderKind>,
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

### 5.2 Strict Non-Reentrant Lock Hierarchy

All mutations that coordinate across threads acquire locks in the following **strict total order** (`Orchestrator.ts:21006-21148`, `ThreadCommandExecutor.ts:8-32`, `KeyedLock.ts:17-53`):

```
Rank 0: deletionLock(root_or_target_thread_id)
Rank 1: messageIntakeLock(thread_id)
Rank 2: threadLock(ancestor_thread_id)   -- strictly shallower delegation_depth first
Rank 3: threadLock(descendant_thread_id) -- strictly deeper delegation_depth next
```

**Enforcement Rules:**
1. **Non-reentrant:** Attempting to re-acquire a key already held by the current logical call fails immediately in debug/test builds (`LockRankViolation` panic/error) instead of deadlocking silently.
2. **Depth-ordered multi-thread locking:** Whenever an operation needs two thread locks (e.g. `DelegateTask` or `CancelDelegatedTask`), it acquires `parent_thread_id` (rank `2 + parent.depth`) before `child_thread_id` (rank `2 + child.depth`). Sibling locks (equal depth) are ordered lexicographically by `ThreadId.as_str()`.
3. **Background child→parent reactions release child lock FIRST (`Orchestrator.ts:21351-21354`):**
   When a child run finishes, escalates a question, or cancels, its worker **releases `threadLock(child_thread_id)` completely** before enqueuing or executing the parent reaction that acquires `threadLock(parent_thread_id)`. Because the parent reaction re-reads durable child projections inside its transaction, releasing early is race-safe and eliminates all parent↔child lock inversions.

### 5.3 4-Lane Effect Outbox, `DelegateLaunchAdmission`, Causal FIFO & 3 Bypasses

Matching `T3/EffectWorker.ts:1159-1261` and `T3/EffectOutbox.ts:194-213`, each lane distinguishes **`soft_slots`** (nominal concurrency), **`hard_in_flight_cap`** (absolute upper bound on simultaneous in-flight executions), and **`soft_slot_release_after`** (how long a slow execution holds a soft slot before releasing it so other threads can proceed while the slow execution continues running under `hard_in_flight_cap`—this is **NOT** a retry-triggering step timeout!):

| Lane | `soft_slots` | `hard_in_flight_cap` | `soft_slot_release_after` | Effect Kinds | SQL-Enforced Per-Class Admission Policy (B8) |
|---|---|---|---|---|---|
| `Control` | 8 | 16 | 30 s | `ApplyModelSelection`, `ApplyThreadTitle`, `ProviderTurnInterrupt`, `RuntimeRequestRespond`, `ProviderThreadDetach`, `ProviderThreadRollback`, `DelegatedTasksStop` | **Interrupt reserve via `admission_class = 'interrupt'`:** claims `admission_class = 'interrupt'` (`ProviderTurnInterrupt`, `DelegatedTasksStop`) first up to all free slots; reserves `>= 2` soft slots (and `4` hard slots) exclusively for `interrupt` before issuing a second claim for `admission_class = 'other'`. 100 `other` control rows can never starve a Stop. |
| `Turns` | 20 | 64 | 10 s *(releases soft slot on slow cold start; execution continues under hard cap)* | `ProviderTurnStart`, `ProviderTurnRestart`, `ProviderTurnSteer`, `ProviderRuntimeContinue` | **Foreground reserve & keyset-paged quota filter:** claims `admission_class = 'foreground'` (non-subagent threads) first; when `free_hard_slots <= 1`, claims `foreground` ONLY. When `free_hard_slots >= 2` and slots remain, claims `admission_class = 'delegate'`. Whenever `DelegateLaunchAdmission.quota_blocks()` is non-empty, `ClaimEffects` keyset-pages over `(available_at, priority DESC, seq_order)` (explicit upper bound: `MAX_QUOTA_SCAN_PAGES = 16`, page size `32`, max `512` heads scanned per tick), skipping rows whose `(provider_instance_id, model)` matches `QuotaFilter.blocked_pairs` so 100 blocked-provider rows never hide a healthy provider. |
| `Titles` | 3 | 3 | 30 s | `ThreadTitleGenerate` | Equal soft/hard caps (`3/3`), `admission_class = 'other'`; guarantees at most 3 concurrent title generations even after soft-slot release. |
| `Housekeeping` | 4 | 8 | 30 s | `CheckpointCapture`, `WorktreeCleanup`, `CheckpointPrune`, `ThreadArtifactsCleanup`, `EventLogPrune`, `DeletedThreadPurge` (+ `EffectKind.Unknown`) | Claims `admission_class = 'other'` with `deleted_thread_cleanup = 0` (live `CheckpointCapture` & threadless ops) strictly before `deleted_thread_cleanup = 1` (bulk deleted-thread cleanup). |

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

#### Causal Per-Thread FIFO, Threadless Effects, Head-Recompute Bounds & the 3 Documented Bypasses

Whenever `StoreWriter` mutates `effect_outbox`:
- **Threadless effects (`thread_id IS NULL`, e.g. `EventLogPrune`, S6-9):** Have zero per-thread causal blockers; they insert directly into `effect_runnable_heads` (`admission_class = 'other'`, `thread_id = NULL`) on enqueue, delete directly by `effect_id` on claim/cancel/settle, and re-insert on retry.
- **Thread-scoped effects (`thread_id IS NOT NULL`):** `StoreWriter` loads **ALL** unsettled rows (`status IN ('pending', 'running')`) for `T` and recomputes `effect_runnable_heads` for `T`.
  - **Complexity bound (S6-8):** Recompute cost is O(U_thread) where `U_thread` is the unsettled count on that single thread (`U_thread` is capped by `MAX_UNSETTLED_EFFECTS_PER_THREAD = 256` for normal threads; furthermore, enqueueing a non-bypassing effect onto a thread that already has a `running` or earlier `pending` non-title blocker skips full recompute in O(1)). Thus even with 50,000 pending effects across 1,000 threads (<= 50/thread), every commit and claim stays O(1) amortized / O(log N) indexed.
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
/// Conservative on `EffectKind.Unknown(_)`: never bypasses (returns `false`) with zero allocations.
@budget(max_heap_allocs: 0)
pub fn can_bypass(candidate: view EffectHead, blocker: view EffectHead) -> bool {
    if candidate.kind is EffectKind.Unknown(_) || blocker.kind is EffectKind.Unknown(_) {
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
    // Note asymmetry: an earlier pending `CheckpointCapture` does NOT bypass a `running` Rollback.
    if candidate.kind is EffectKind.ProviderThreadRollback
        && !candidate.restore_files
        && blocker.kind is EffectKind.CheckpointCapture
    {
        return true
    }

    // Bypass 3: `ProviderTurnInterrupt` bypasses queued/running `ProviderTurnSteer`
    // so an urgent stop is never stuck behind a slow steer RPC.
    // Note asymmetry: an earlier pending `ProviderTurnSteer` does NOT bypass a `running` Interrupt.
    if candidate.kind is EffectKind.ProviderTurnInterrupt
        && blocker.kind is EffectKind.ProviderTurnSteer
    {
        return true
    }

    false
}
```

### 5.4 No In-Process Lease Theft, Terminal Failure Settlement & `reconcileAfterProcessLoss`

1. **Zero in-process lease-expiry theft (`137_EffectClaimIndex.ts:7-11`):**
   There is no `lease_expires_at` column. Once a worker claims an effect (`status = 'running'`), no other in-process worker can steal it while the process is alive.
2. **Cooperative in-flight cancellation & linear `CancelSource` registry (Compiler-Verified, B2):**
   Because `std.tasks.CancelSource` is linear (`?Discard`), it cannot be stored directly as the value type of `std.SecureMap<K, V>` (which requires `V: Discard`). Instead, `InFlightEffects` stores linear `CancelSource` handles in **`std.SlotMap<std.tasks.CancelSource>`** (`?Discard`) indexed by **`std.SecureMap<EffectId, std.SlotMap.Key<std.tasks.CancelSource>>`**, wrapped in `std.sync.Shared<std.sync.Mutex<InFlightEffects>>`:
   ```blood
   pub struct InFlightEffects {
       sources: std.SlotMap<std.tasks.CancelSource>,
       by_effect_id: std.SecureMap<EffectId, std.SlotMap.Key<std.tasks.CancelSource>>,
   }
   ```
   **Explicit `CancelSource.close` ownership law (verified in `b2-proto/src/main.blood`):**
   - `register(effect_id)`: if an old entry exists for `effect_id`, removes it from both maps and calls `CancelSource.cancel(old)` + `CancelSource.close(move old)`; inserts a fresh `src = CancelSource.new()` into `sources`, indexes its `SlotMap.Key` in `by_effect_id`, and returns `worker_src = CancelSource.share(src)` to the worker task.
   - `cancel_effect(effect_id)` / `cancel_all()`: borrows the `CancelSource` view via `SlotMap.get_view` and calls `CancelSource.cancel(src_view)` without removing it.
   - `unregister(effect_id)`: called in the worker's `defer` (alongside `CancelSource.close(move worker_src)`); removes the `SlotMap.Key` and calls `CancelSource.close(move src)`.
   - `close_all(move reg)`: invoked via `std.sync.Shared.release_mutex_with` on runtime teardown; consumes `SlotMap.into_values(move reg.sources)` via `std.Vec.drain_with` and calls `CancelSource.cancel(src)` + `CancelSource.close(move src)` on every remaining source.
   - Before settling completion or retry, `StoreWriter.SettleEffect` checks `status == 'running'` in SQLite: if already `cancelled`, it returns `SettleEffectResult.AlreadyCancelled` without overwriting status.
3. **Stale Turn-Effect Execution Guard (B1):**
   Before dispatching `ProviderTurnStart`, `ProviderTurnRestart`, or `ProviderRuntimeContinue`, the `Turns` worker verifies inside its attempt-allocation / dispatch precondition that **`run.status == Starting && run.queue_held == 0 && (entry.attempt_id matches run.active_attempt_id)`**. If the run was held, cancelled, finalized, or superseded by a newer attempt, the worker does **not** contact the provider and settles the effect as a stale no-op (`Completed`).
4. **Undecodable / Unknown Effect Row Handling (`T3/EffectOutbox.ts:932-940`, P2-11):**
   If a claimed row has `EffectKind.Unknown(_)` (preserved cleanly through `EffectHead` during head recomputation, routed to `Housekeeping`) or malformed `payload_json`, the worker does **not** retry or leave it blocking the thread: it immediately commits `SettleEffect(EffectSettlement.Failed { code: "undecodable_effect_row", ... })` and runs the `run_id` failure settlement (if `run_id` is non-null) in the same transaction.
5. **Atomic Terminal Failure Settlement (All 18 `EffectKind`s):**
   Whenever an effect exhausts `max_attempts` or fails non-retryably, `StoreWriter.SettleEffect` executes the domain settlement in the **same `BEGIN IMMEDIATE` transaction** as `UPDATE effect_outbox SET status = 'failed'` so no thread or run ever wedges permanently:

   | `EffectKind` | Atomic Domain Settlement Committed With `status = 'failed'` |
   |---|---|
   | `ProviderTurnStart`, `ProviderTurnRestart`, `ProviderRuntimeContinue` | Guarded by `owns_starting_run` (`run.status == Starting && active_attempt matches`): finalize run `Failed` (`failure_code = "turn_start_failed"`), release `ux_runs_active_per_thread`, emit `FailureNotice`, recompute `work_state`, wake parent cohort if subagent, trigger queue drain (`failStartingRun`). |
   | `ProviderTurnInterrupt` | If run still `Starting | Running` with `interrupt_requested == 1`: force-settle run `Interrupted` (`stop_reason = "interrupt_timeout"`), cancel pending steers/requests, release active slot, wake parent cohort, trigger queue drain. |
   | `ProviderTurnSteer` | Mark `SteerRequest` turn item `SteerDeclined`, requeue steer message via `steer_queue_position` if run is still live or terminal-completed. |
   | `RuntimeRequestRespond` | Mark `runtime_requests.status = 'expired'` (`response_mode = 'not_resumable'`), emit error notice, clear child task `WaitingForInput` if escalated. |
   | `ApplyModelSelection`, `ApplyThreadTitle`, `ThreadTitleGenerate` | Record non-fatal warning event; thread stays runnable (zero lockup). |
   | `CheckpointCapture` | Clear `runs.awaiting_checkpoint_capture = 0`, emit `CheckpointCaptureFailed`, trigger queue drain (`reactAfterFailedCapture`) so subsequent queued turns never wedge. |
   | `ProviderThreadDetach` | Clear `is_active_owner = 0` on `provider_threads` so replacement session can attach. |
   | `ProviderThreadRollback` | Emit `RollbackFailed` event; leave thread unlocked and runnable. |
   | `DelegatedTasksStop` | Record durable `stop_cascade_incomplete` warning; `threads.stop_requested = 1` still blocks any further child spawns. |
   | `WorktreeCleanup`, `CheckpointPrune`, `ThreadArtifactsCleanup`, `EventLogPrune`, `DeletedThreadPurge` | Retain `status = 'failed'` row **forever** (never auto-pruned) as cleanup guard; emit maintenance alert event. |

6. **Startup `reconcileAfterProcessLoss(now_ms)` (`EffectOutbox.ts:826-866`):**
   Runs once at startup **inside a single `BEGIN IMMEDIATE` transaction**, strictly **before** recovery Step 2 evaluates runs or enqueues any `ProviderTurnRestart` or `ProviderRuntimeContinue` effects:
   - All rows with **`status IN ('pending', 'running')`** and `effect_is_process_bound(kind) == true` (the 7 `PROCESS_BOUND` kinds) → `status = 'cancelled', completed_at = now_ms, last_error = 'process_loss'`. *(Cancelling `pending` as well as `running` prevents a surviving pending `ProviderTurnStart` from racing a newly enqueued `ProviderTurnRestart`!)*
   - All rows with `status = 'running'` and `effect_is_process_bound(kind) == false` (the 11 `REPLAY_SAFE` kinds, plus any `Unknown` rows) → `status = 'pending', claimed_at = NULL, claim_token = NULL, available_at = now_ms` (preserving `attempt_count`). *(Note: Step 2 then cancels any unsettled `Turns` effects — including requeued `ProviderRuntimeContinue` — for a run before applying that run's recovery row; see B1 in §8.1.)*
   - Rebuild `effect_runnable_heads` across all remaining `pending` rows (both thread-scoped and threadless).
   - All rows with `status = 'failed'` are left untouched (never auto-pruned).

### 5.5 Retry/Backoff via `pkg/vendor/schedule`

Retries separate **monotonic backoff** (`u64` ns) from **wall-clock cron triggers** (`i64` ns), using verified `pkg/vendor/schedule` signatures (`schedule.blood:406-489`, `budget.blood:25-100`):
- **Effect & provider transient retries:** Construct the zero-alloc `schedule.Schedule` AST via verified fallible method calls (Blood has no `|>` operator and `exponential` takes only `base_ns`):
  ```blood
  let retry_sched: schedule.Schedule = schedule.exponential(250_000_000u64)
      .capped(30_000_000_000u64)?
      .jittered(schedule.Jitter.Full)?
      .with_recurs(5u64)?
  ```
  Because `schedule.Driver` is opaque/non-serializable, durable retry persistence stores `(attempt_count, available_at)` in `effect_outbox` and computes each next delay deterministically via `next_backoff_ns(retry_sched, attempt_count, entropy_seed)` by stepping a fresh `Driver` to `attempt_count`. In-memory tight retry loops (e.g., transient `Error.Busy` settlement retry) drive `Driver.step(now_mono_ns, entropy, hint)` directly without calling `schedule`'s blocking `run.blood` runners.
- **Shared retry storm protection (`schedule.RetryBudget`):** Wrap `schedule.RetryBudget.new(capacity, reward)` in `std.sync.Shared.new(budget)` per provider instance—for example `RetryBudget.new(capacity: 50u64, reward: 1u64)` spending `cost: 5u64` per retryable failure via `budget.try_spend(5u64)` and refilling via `budget.record_success()` on each successful provider call (giving an initial 10-retry burst and a 20% steady-state retry-to-success ratio without any heap allocations or FDs).
- **Wall-clock schedules (extensions only):** Recurring jobs use `schedule.CronSchedule` (24-byte `Copy`, wall-clock `i64` ns) with a caller-supplied timezone offset callback (`next_after_with_offset`), never mixing wall-clock instants into monotonic `Driver` clocks.

### 5.6 Streaming Pipeline: Coalescing, `ProviderCommitBatch`, `CommandOutputHub`, and `LiveStreamBudget`

1. **`ProviderTextDeltaCoalescer` & Idle Flush Merge:**
   - Each live attempt's consumer task merges the provider event channel with an idle-flush ticker using **halt-on-left** semantics (`RunExecutionService.ts:2546-2553`): when the provider stream closes, the idle-flush task is cancelled immediately and never keeps the stream alive.
   - Adjacent `AssistantMessage` / `Reasoning` text deltas for the same `(attempt_id, item_id)` pass through the stream's stateful `StreamRedactor` (§9.3), append into an in-memory buffer, and flush on: (a) non-delta event boundary, (b) `>= 16 KiB` buffered text, or (c) `50 ms` idle clamp (`now = max(wall_now, woke_at)` guarded by monotonic clock so early timer wakeups never spin). Non-streaming provider metadata (`ToolCallStarted.args_json`, `ToolCallFinished.summary_json`, `RuntimeRequestOpened.payload_json`, `last_error`, `failure_message`) also passes through `StreamRedactor.redact_complete_str` before entering `ProviderCommitBatch` (S6-6).
2. **`ProviderCommitBatch` (`ProviderCommitBatch.ts:117-143`, S6-11):**
   - Aggregates streaming snapshot commits across concurrent runs into one `WriteReq.CommitProviderBatch` transaction:
     - **Batch limits:** up to `64` raw incoming units OR `1 MiB` serialized payload, whichever hits first.
     - **Order-preserving coalescing (BEFORE SQL):** Adjacent streaming deltas for the same `(thread_id, run_id, item_id)` concatenate in memory into one `ProviderBatchUnit.AppendTextDelta` unit while preserving strict causal order relative to non-coalescable control/tool events.
     - **Append-only chunked writes & rolling savepoint:** Each post-coalescing unit executes inside `SAVEPOINT batch_unit` → `INSERT INTO turn_item_chunks ...` (or targeted DML) → `RELEASE batch_unit` (on error: `ROLLBACK TO batch_unit; RELEASE batch_unit`), so one stale CAS failure (`writeIfRunCurrent`) rejects only that unit without poisoning other runs in the batch. *(Reuses a single rolling savepoint name to stay well under `bsqlite`'s 64-savepoint cap; 64 streaming deltas on 1–4 active runs coalesce into `<= 4` units -> `<= 12` SQL statements total including savepoints, and worst-case 64 distinct non-coalescable units stay `<= 3` statements per unit inside `1` transaction.)*
     - **Backpressure & fairness:** max `256` queued batch units; `30 s` anti-starvation flush ceiling; `100 ms` background barrier before low-priority streaming flushes contend with foreground control commits.
3. **`CommandOutputHub` (64 KiB ANSI-Folding Ephemeral Ring):**
   - Tool shell stdout/stderr chunks pass through `StreamRedactor` (§9.3), bypass SQLite entirely, and stream into a per-`(thread_id, call_id)` fixed `64 KiB` ring buffer (`CommandOutputHub`) that folds carriage-return (`\r`) progress bars and trims partial UTF-8/ANSI CSI sequences on ring wrap (`floor_char_boundary`).
   - Only a bounded summary tail (`<= 8 KiB`) is persisted into `turn_items.payload_json` when the tool finishes.
4. **Subscribe-Before-Highwater, `StreamFrame` & ACK-Credited `LiveStreamBudget` (`LiveStreamBudget.ts:439-501`):**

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
    /// Emitted first on every stream open so clients negotiate UTF-8 byte offsets explicitly (AppA-2).
    Handshake {
        protocol_version: u32,
        offset_encoding: OffsetEncoding,
        event_log_id: str,
    },
    Snapshot {
        snapshot_sequence: Sequence,
        thread_json: str,
    },
    Event {
        sequence: Sequence,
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
    NeedsResync {
        reason: str,
        pruned_through: Sequence,
    },
}
```

   - **Subscribe-Before-Highwater Protocol:**
     1. Register the subscriber's bounded `std.sync.Channel<StreamFrame>` in `LiveStreamHub` **first** (buffering live events arriving during snapshot read).
     2. Read the bounded snapshot from `StoreReaderPool` and record `snapshot_sequence` (high-water mark).
     3. Emit `StreamFrame.Handshake` (`offset_encoding: Utf8Bytes`), then `StreamFrame.Snapshot`, then drain buffered live events dropping any with `sequence <= snapshot_sequence` and verifying contiguous sequence progression (`event_log_pruned_through` check).
   - **ACK-Credited Budget:** Each subscriber carries `LiveStreamBudget { max_items: 1_000, max_bytes: 8_388_608 }`. Publisher debits exact UTF-8 byte length on non-blocking `try_send` and credits back only when the downstream transport pulls/ACKs the frame. On overflow, the hub drops the live queue and marks the subscriber `NeedsResync` (sending a single `StreamFrame.NeedsResync` marker instead of blocking `StoreWriter` or leaking memory).
   - **UTF-8 Delta Offset Contract (Appendix A #2):** Native Blood streaming defines `utf8_offset` strictly in **UTF-8 byte offsets** on scalar boundaries (`str.floor_char_boundary`), announced in `StreamFrame.Handshake`. Any legacy UTF-16 frontend converts offsets only in an optional wire-edge bridge.

### 5.7 Version-Fenced `DueHint` Single-Timer Scheduler & Clock-Setback Clamping

Instead of spawning one sleeping task per delayed effect, usage-limit resume, or pending settle script, a single `DueHintScheduler` task (in Scope 3) sleeps on a repeatable cap-1 wake channel `wake_ch: std.sync.Channel<()>` using `wake_ch.recv_timeout(sleep_ns)` until the earliest `next_due_at_ms`:

```blood
namespace orch.runtime

pub struct DueHintState {
    pub version: u64,
    pub next_due_at_ms: Option<i64>,
    pub last_wall_ms: i64,
    pub last_mono_ns: u64,
}
```

- Any commit that inserts a future `available_at` (delayed outbox retry, `threads.usage_limit_resume_at`, `pending_settle_scripts`) increments `version`, updates `next_due_at_ms = min(current, candidate)`, and signals `wake_ch.try_send(())` (ignoring `.Full`).
- **Clock-Setback Clamping (`T3/EffectOutbox.ts:591`):** On each wake, `DueHintScheduler` compares wall-clock delta (`now_wall_ms - last_wall_ms`) against monotonic elapsed time (`(now_mono_ns - last_mono_ns) / 1_000_000`). If wall clock jumped backwards by more than `5_000 ms` relative to monotonic time, it dispatches `WriteReq.RunMaintenance(MaintenanceOp.RescheduleAfterClockSetback { now_ms, max_backoff_ms: 30_000i64 })` to clamp any pending `effect_outbox.available_at` / `effect_runnable_heads.available_at` / `pending_settle_scripts.available_at` exceeding `now_ms + max_backoff_ms` back to `now_ms + max_backoff_ms` so NTP backward corrections never stall retries for hours.
- **Version Fence:** After waking due lanes/reactors and querying the next earliest `db_next_due`, `DueHintScheduler` writes `next_due_at_ms` **only if `state.version == v`**. If a writer bumped `version` concurrently, the loop immediately re-evaluates without missing an earlier deadline.

### 5.8 Clean Inside-Out Shutdown & Drain Protocol (Compiler-Verified in `b2-proto/`)

Shutdown is strictly two-part so callers can signal shutdown from anywhere inside `OrchestratorRuntime.run(cfg) { rt => ... }` while the enclosing lexical scopes execute the deterministic drain inside `defer` blocks (guaranteeing identical drain on both normal return and `?` failure exit):

- **Signal (`rt.shutdown(grace_ms)`):** Transitions the intake gate to `Draining` (rejecting new external commands without dropping in-flight finalization writes), records `grace_ms`, and calls `std.tasks.CancelSource.cancel(rt.scope3_cancel)`. Returns immediately—never joins inline.
- **Inside-Out Scope Drain (Executed Automatically in `OrchestratorRuntime.run` `defer` Blocks):**
  1. **Release `RuntimeHandle` sinks & Drain Scope 3 (innermost pollers only):** Release caller's `RuntimeHandle` sinks/handles, ensure `CancelSource.cancel(scope3_cancel)` has fired (which cancels Scope 3's `scope_token()` via its watcher task), close `due_wake_ch`, and `scope3_task.join_ok()`. Scopes 0–2 remain **uncancelled** so channels stay open for final commits.
  2. **Drain Scope 2 (`SessionSupervisor` + 4 Lane Workers + RunExecution):** Close `sup_ch` (waking `SessionSupervisor`'s `defer` which sets `slot.request_close()` + `Sink.close(cmd_sink)` on every live idle or active ACP actor, closes `start_ch`, and joins every actor task within `grace_ms`), close all 4 lane repeatable wake `Channel<()>`s, cancel straggling in-flight effects after `grace_ms` via `in_flight.cancel_all()`, and join `sup_task` and all lane tasks.
  3. **Drain Scope 1 (`ProviderCommitBatch`):** Close `batch_ch` so remaining coalesced streaming chunks flush to `StoreWriter`, and `batch_task.join_ok()`.
  4. **Finalize & Drain Scope 0 (`StoreWriter`):** If all provider turns settled/detached cleanly within `grace_ms`, send `WriteReq.RunMaintenance(MaintenanceOp.RecordCleanShutdown)` (setting `orch_meta.last_clean_shutdown_at` and marking never-dispatched user runs `has_unclaimed_shutdown_resend = 1` so planned restarts do not burn `process_loss_count`), run `PRAGMA wal_checkpoint(TRUNCATE)`, close `write_ch`, and `writer_task.join_ok()`.
  5. **Consume linear handles in LIFO order:** Drain/close `write_ch`, `batch_ch`, `sup_ch`, `lane_wake_ch`, `due_wake_ch`; close `StoreReaderPool` and `StoreWriter` `bsqlite.Database` handles; release `scope3_cancel` (`CancelSource.close`) and `in_flight` (`Shared.release_mutex_with` calling `InFlightEffects.close_all`).

---

## 6. Subagent Orchestration Protocol

### 6.1 Core Subagent Tools & Contracts

The orchestration control plane exposes **6 canonical core orchestration tools** (plus `tool_search` and `tool_call` for deferred discovery, §6.9) to any provider adapter via `orch.mcp` (layered atop vendored Blood `0.0.25` `pkg/mcp` + `pkg/jsonrpc`):

| Tool Name | Mode / Behavior | Blocking? | Idempotency Key |
|---|---|---|---|
| `delegate_task` | Spawns a child thread (or a tracked follow-up run on an existing finished child thread via `reuse_child_thread_id`) + child run under the authenticated `caller` `parent_run_id` in `async` or `wait` mode. | `async`: no; `wait`: blocks off-lock up to `timeout_ms` (max `45_000 ms`) | `stable_command_id("delegate_task", parent_run_id, client_request_id)` |
| `task_status` | Reads durable projection + live `workState` + read-only native child work for one `task_id` owned by caller's thread tree; reading a terminal `ResultAvailable` marks `completion_delivery = Acknowledged`. | No | Read-only (ack write keyed by `(task_id, delivery_generation)`) |
| `task_cancel` | Idempotently cancels a live delegated task, sets durable `stop_requested = 1` on its entire descendant subtree, and cascades cancellation. | No | `stable_command_id("task_cancel", parent_run_id, task_id)` |
| `pending_request` | `action: list \| read \| respond` for pending **`UserQuestion`** requests on caller's own thread or descendant child threads (`toolkits/thread/tools.ts:166`). **Cannot list, read, or approve `Approval` or `SecretRequest` items** (human-only via `AuthContext`). | No | `stable_command_id("pending_request", caller_run_id, request_id)` |
| `orchestrator_capabilities` | Returns available `ProviderInstanceId`s, models, valid `options` schemas, effective `RuntimeMode` / `InteractionMode` ceilings from `AuthContext`, and registered `IsolationKind`s. | No | Read-only |
| `submit_output` | Validates and records structured JSON output against the current run's `output_schema_json` (runtime Draft 2020-12 JSON Schema subset). | No | `(run_id, sha256(output_json))` |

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

### 6.3 Durable Parent-Run Generation/Cohort Delivery State Machine

To prevent 30 concurrent child completions from firing 30 separate wake turns—or losing a child result when a wake run fails—every parent run owns a `DelegatedCompletionCohort` (`orchestrationV2.ts:887-922`, `Orchestrator.ts:18561-18740, 19634`):

1. **Cohort Lifecycle (`CohortDisposition`, B5):**
   - `Open`: Parent run is active or waiting on children; terminal children accumulate with `completion_delivery = Pending`.
   - `Stopped`: Parent was explicitly interrupted/stopped (`T3/Orchestrator.ts:5228-5246`). **In the stop transaction itself**, every `Pending` and `Claimed` delegated task belonging to the stopped cohort transitions atomically to `completion_delivery = Disposed` (except tasks explicitly flagged `keep_open`). Any child task that reaches terminal status *later* while its parent cohort remains `Stopped` (and `!reopened_after_stop`) transitions **directly to `Disposed`** instead of accumulating in `Pending`. Thus a stopped parent (including a cancelled middle thread in a depth-3 chain) never stays stuck in `WaitingForChildren` forever and cleanly reaches `ResultAvailable` to report back to its own parent. If a subsequent accepted user/wake turn reopens delivery, `reopened_after_stop = true` is set for newly spawned tasks.
   - `Disposed`: Parent thread deleted or cohort permanently abandoned; all remaining undelivered tasks transition to `Disposed`.
2. **Exact 3 Cohort Claim Rules (Batching Without Overwriting):**
   When a delegated child reaches `WorkState.ResultAvailable` (terminal task status) and its parent cohort is `Open` (and `completion_wake == Always` or parent run is no longer live):
   - **Rule 1 — No active delivery (`cohort.delivery == None`):** Allocate `gen = cohort.next_generation`, increment `cohort.next_generation += 1`, set `cohort.delivery = Some { generation: gen, message_id, task_ids: [task_id] }`, mark task `Claimed (delivery_generation = gen)`, and atomically enqueue one `QueueLane.Completion` wake run on the parent thread.
   - **Rule 2 — Active delivery run exists and is still `Queued` (`Orchestrator.ts:18622`):** **Append** `task_id` to `cohort.delivery.task_ids` under the **same `generation`**, update the queued wake message payload with the combined results, and mark the newly completed task `Claimed (delivery_generation = delivery.generation)`—creating **zero** extra wake turns!
   - **Rule 3 — Active delivery run is already in flight (`Starting | Running`, `Orchestrator.ts:18666`):** Leave the newly completed sibling task `Pending` (do **not** overwrite `cohort.delivery`). When the in-flight delivery run terminates, the run-end listener claims all remaining `Pending` tasks into a single successor generation wake.
3. **Delivery Completion & Failure Recovery (`Claimed → Pending`):**
   - `Claimed → Delivered` when the parent's `Completion` wake run is accepted by the provider (`prompt_accepted = true`).
   - `Delivered → Acknowledged` when the parent wake run completes OR caller reads the completed task via `task_status`.
   - **Wake Failure / Unread Steer Recovery (`Orchestrator.ts:19634`):** If the wake run transitions to `Failed` or `Interrupted`, or was injected as a steer that went unread, atomically revert every `Claimed` task matching that `delivery_generation` back to `Pending` and increment `delivery_retry_count` (up to `MAX_COHORT_WAKE_RETRIES = 3`; after 3 failed wake attempts, transition to `Disposed` and emit `CohortWakeExhausted` so tasks never stay stuck in `Claimed` forever).
   - **CAS Guard (`updateDelegatedCompletionOnly`):** Every delivery transition verifies `(task_id, expected_delivery_state, expected_generation)` inside `StoreWriter`.

### 6.4 `workState` Derivation & `mode: "wait"` Uninterruptible + Startup Upgrade

1. **`workState` Derivation (`subagentProjection.ts:423-497`):**
   Pure projection function evaluated inside `orch.store.projections` on every thread/run/child commit (with consistent 4-state `WorkState = Idle | Working | WaitingForChildren | ResultAvailable` everywhere):
   - **`Working`:** Thread has any active (`Starting | Running`) run, OR any **non-held `Queued` run** (`status == Queued && !queue_held`), OR any held user-authored run (`status == Queued && queue_held && user_authored`), **OR `threads.usage_limit_resume_at IS NOT NULL`** (B6: a usage-limit-parked thread is actively waiting to resume, never reported finished early! Because `WriteReq.DispatchDueUsageLimit` clears `usage_limit_resume_at = NULL` and inserts the linked unheld `Queued` continuation run in the same TX, `work_state` stays continuously `Working` with zero gap).
   - **`WaitingForChildren`:** Not `Working`, and thread has any delegated child whose `status IN (Pending, Running, WaitingForInput)` OR whose `completion_delivery IN (Pending, Claimed)`, OR any active **read-only native child work** reported by the provider adapter (`holds_completion == true`). *(Because §6.3 B5 disposes `Pending`/`Claimed` tasks on cohort stop and settles late children of stopped cohorts directly to `Disposed`, a stopped parent never wedges here.)*
   - **`ResultAvailable`:** Not `Working` and not `WaitingForChildren`, and thread has at least one terminal work run (`Completed | Failed | Interrupted | Cancelled`). **`ResultAvailable` means this thread's own work AND all its descendants' work are finished.**
   - **`Idle`:** Otherwise (no work runs and no live/undelivered children).
   - **Nested Completion Gate:** A delegated task transitions to terminal (`Completed | Failed | Cancelled`) and triggers parent cohort delivery **only when its child thread's `work_state` reaches `WorkState.ResultAvailable`**—never merely when the child's first run ends while grandchildren are still working or while the child is parked on `usage_limit_resume_at`!
2. **`mode: "wait"` Inline Acknowledgement, Uninterruptible Finalizer & Startup Crash Upgrade (`OrchestratorMcpService.ts:2434, 2639, 2680-2761`, B4):**
   - A `delegate_task(..., mode: Wait, timeout_ms <= 45_000)` starts with `completion_wake = CompletionWake.SettledOnly` (expecting to return inline to the waiting tool call without firing a separate async completion wake while the parent run is live).
   - The MCP handler allocates a fresh one-shot `std.sync.WaitFlag` and waits for the child thread to reach `WorkState.ResultAvailable` OR an escalated `UserQuestion` OR `timeout_ms` OR caller cancellation.
   - **Inline Success Acknowledgement (B4):** When the child reaches `WorkState.ResultAvailable` within `timeout_ms`, **before** returning the terminal result inline to the waiting caller, the handler commits `WriteReq.AcknowledgeWaitTask { task_id, expected_generation }` transitioning `completion_delivery: Pending → Acknowledged` with a generation CAS check (and recomputing the parent's `work_state`!). If the commit loses a race to an already-claimed cohort wake (`Ok(false)`, i.e. `completion_delivery` is already `Claimed`/`Delivered`), the handler still returns the terminal result inline and **leaves the cohort claim untouched**. Because a winning inline wait moves the task to `Acknowledged`, (a) a nested parent finishes cleanly to `ResultAvailable` with zero unnecessary wake run, and (b) a subsequent process restart's Step 1b will NOT re-deliver the already-read result!
   - **In-Process Uninterruptible Finalizer (`defer`):** If the wait exits due to timeout, escalated question, or cancellation before returning a terminal result inline, a `defer` finalizer sends `WriteReq.UpgradeCompletionWake { task_id }` upgrading `completion_wake = Always` (and immediately triggering cohort delivery if the child finished in the race window).
   - **Crash-During-Wait Startup Upgrade (§8.1 Step 1b):** Because a process crash skips in-process `defer` finalizers, startup recovery upgrades **every** undelivered `delegated_tasks` row with `completion_wake = 'settled_only'` and `completion_delivery = 'pending'` to `completion_wake = 'always'` **before** outbox lanes open, immediately triggering cohort delivery for any child that already settled. Thus `mode: "wait"` results are delivered **exactly once** across inline returns, timeouts, and crashes.

### 6.5 `submit_output` Runtime JSON Schema Subset Validator (Fail-Closed Keyword Check)

Because `output_schema_json` is supplied dynamically at runtime per run/delegate, `submit_output` uses a pure, zero-FFI **Draft 2020-12 JSON Schema Subset Validator** in `orch.core`:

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

- **Supported Keywords (Exact Allow-List):** `type` (`null|boolean|integer|number|string|array|object` + type arrays), `enum`, `const`, `properties`, `required`, `additionalProperties` (bool or subschema), `items`, `prefixItems`, `minItems`/`maxItems`, `minLength`/`maxLength`, `minimum`/`maximum`/`exclusiveMinimum`/`exclusiveMaximum`, `anyOf`/`oneOf`/`allOf`, `$defs` + local `#/$defs/...` `$ref`, plus non-validating annotation keywords (`title`, `description`, `default`, `$schema`, `$comment`).
- **Fail-Closed Unsupported Keyword Rejection at Creation Time:** `validate_schema_definition` runs under lock when `DelegateTask` or `SubmitMessage` supplies `output_schema_json`. Any keyword outside the allow-list (such as `pattern`, `format`, `patternProperties`, `dependentRequired`, `if`/`then`/`else`, `not`, or remote HTTP/file `$ref`) is **rejected immediately** with `ToolFailureCode.InvalidInput`, naming the unsupported keyword and JSON Pointer path so caller constraints are never silently ignored.
- **Safety Caps:** Iterative (non-recursive) `$ref` cycle worklist rejects unguarded cycles (cycles not crossing an `array`/`object` property boundary), schema nesting depth `> 32`, and schema size `> 64 KiB`.
- **Structured Validation Loop & Completion Gate:** When `submit_output` fails validation, the tool returns `ToolFailureCode.OutputSchemaMismatch` with concrete `SchemaViolation` entries truncated to `<= 2_000` bytes at a valid `str.floor_char_boundary`. If a run specifies `output_schema_json` and finishes without valid `submitted_output_json`, finalization injects one bounded correction steer (default 1) or fails the run with `failure_code = "missing_structured_output"`.

### 6.6 `QueuedRunOrder`: 3-Lane Sparse Integer Ordering & `MoveQueuedRun`

Replacing JS floating-point `0.5` midpoints with exact `i64` arithmetic (`QueuedRunOrder.ts:11-110`):

```blood
namespace orch.core

pub const QUEUE_GAP: i64 = 2_000_000
pub const STEER_OFFSET: i64 = 1_000_000

/// Position for appending a normal run to its lane given 1-based monotonic ordinal.
@budget(max_heap_allocs: 0)
pub fn last_queue_position(ordinal: i64) -> i64 {
    ordinal * QUEUE_GAP
}

/// Position for inserting a steer/priority item directly after `after_ordinal`
/// without renumbering existing rows.
@budget(max_heap_allocs: 0)
pub fn steer_queue_position(after_ordinal: i64, item_ordinal: i64) -> i64 {
    after_ordinal * QUEUE_GAP + STEER_OFFSET + (item_ordinal % STEER_OFFSET)
}

/// Computes the new sparse integer position for `MoveQueuedRun` (`QueuedRunOrder.ts:46-73`).
/// Returns `.None` only if `after_pos` and `before_pos` have no integer strictly between them,
/// signalling `StoreWriter` to re-space that lane's queued rows by `QUEUE_GAP` in one TX.
@budget(max_heap_allocs: 0)
pub fn move_queued_run_position(after_pos: Option<i64>, before_pos: Option<i64>) -> Option<i64> {
    match (after_pos, before_pos) {
        (.Some(lo), .Some(hi)) => if hi - lo > 1i64 { .Some(lo + (hi - lo) / 2i64) } else { .None },
        (.None, .Some(hi)) => .Some(hi - QUEUE_GAP),
        (.Some(lo), .None) => .Some(lo + QUEUE_GAP),
        (.None, .None) => .Some(QUEUE_GAP),
    }
}
```

**3-Way Lane Selection (Skipping `queue_held = 1`):**
1. Within each lane (`Completion`, `Notification`, `Message`), select the head unheld queued run (`status = 'queued' AND queue_held = 0`) ordered by `(queue_position ASC, requested_at ASC, run_id ASC)` using the non-partial `idx_runs_queued_by_thread_lane`.
2. Across the up-to-3 lane heads, pick the candidate with the smallest `requested_at` (tie-breaker priority: `Completion < Notification < Message`, then `run_id ASC`).
3. Result: Within-lane steer and `MoveQueuedRun` ordering is preserved without renumbering (except rare gap-collapse re-spacing), held recovery runs wait for explicit user review (`ReleaseHeldRun`), and completion wakes never starve behind queued user messages.

### 6.7 Under-Lock Gates, Question Escalation, Stop-Safe Cascading Cancel & Spawn Groups

1. **Exact Under-Lock Order (Receipt Lookup BEFORE Gates; `T3/Orchestrator.ts:20610-20720`):**
   Under `threadLock(thread_id)`, `CommitCommand` executes in strict order:
   1. **Receipt lookup** by `command_id` (replay if `payload_hash` matches; `Conflict` if mismatch).
   2. **`AuthContext` & domain gates:** verify `runtime_mode_ceiling`, `interaction_mode_ceiling`, delegation depth cap, active fan-out cap (configured to match workload, defaults `32/parent`, `64/root`), live question gate, **caller/ancestor `stop_requested` check**, `IsolationKind` registration, and `output_schema_json` keyword/cycle validation. Any gate refusal returns `CommitOutcome.RejectedWithoutReceipt` without writing a receipt so callers can retry after approval or mode change.
   3. **Receipt reservation & 5-artifact atomic commit**.
2. **`DelegatedTaskQuestionReactor` (`UserQuestion` ONLY; `T3/DelegatedTaskQuestionReactor.ts:132,193`):**
   - Escalation applies **strictly to `RuntimeRequestKind.UserQuestion`**. `RuntimeRequestKind.Approval` and `SecretRequest` are **never** escalated to a parent agent model—they route exclusively to `Principal.Human` (enforced from `AuthContext`, §9.1).
   - When a subagent emits a `UserQuestion`, the reactor releases the child lock, acquires the parent lock, marks the child task `WaitingForInput`, sets `escalated_to_thread_id = parent_thread_id`, and emits a parent notification.
   - If the parent was blocked in `mode: "wait"`, the wait exits early with the escalated question metadata (and upgrades `completion_wake = Always`).
   - The parent (or human) answers the `UserQuestion` via `pending_request { action: "respond", thread_id, request_id, answers }` (or `AnswerRuntimeRequest`), validated against `AuthContext` and `asking_started_modes`; the child task returns to `Running` and `RuntimeRequestRespond` is enqueued on the child's `Control` lane.
3. **Stop-Safe Cascading Cancellation, `stop_epoch` Clearing & Spawn Groups (B5, B7):**
   - Cancelling a parent run or calling `task_cancel` walks all currently known descendant threads via iterative BFS over `idx_threads_parent` (zero `WITH RECURSIVE`), and inside the **same atomic cascade transaction**:
     1. Increments `threads.stop_epoch = stop_epoch + 1` and sets **`threads.stop_requested = 1`** on the target and every descendant thread.
     2. Moves all `Pending` and `Claimed` delegated tasks of stopped cohorts to `Disposed` (except tasks explicitly kept open, B5).
     3. Sets `runs.interrupt_requested = 1` on live runs, cancels queued runs, enqueues `ProviderTurnInterrupt`, and enqueues `DelegatedTasksStop` (`REPLAY_SAFE`) stamped with `target_stop_epoch`.
   - **Scoped Stop Clearing on Accepted New Work (B7):** When a previously cancelled thread is legitimately reused—via `SubmitMessage`, a tracked follow-up `DelegateTask { reuse_child_thread_id }`, or `ReleaseHeldRun`—`CommitCommand` checks that **no ancestor** has an active `stop_requested = 1` (or `status IN (Deleting, Deleted)`), then atomically **clears `threads.stop_requested = 0`**, increments `threads.stop_epoch = stop_epoch + 1`, and stamps the new run with `runs.created_at_stop_epoch = threads.stop_epoch`. Reused threads can immediately delegate, recover after crashes, and resume after usage limits.
   - **Anti-Escape Spawn Gate:** Under lock, `DelegateTask` walks the ancestor chain (`parent_thread_id` up to `root_thread_id`) and **refuses spawn** (`CommitOutcome.RejectedWithoutReceipt`, `ToolFailureCode.Conflict`) if the caller's run has `interrupt_requested == 1`, or the caller or any ancestor has `stop_requested == 1` or `status IN (Deleting, Deleted)`.
   - **Epoch-Scoped Rescanning `DelegatedTasksStop`:** The `DelegatedTasksStop` worker loops/rescans descendants until zero live or unmarked descendant threads/runs belonging to `created_at_stop_epoch <= target_stop_epoch` remain, strictly **ignoring** any newer run with `created_at_stop_epoch > target_stop_epoch` (B7), closing both the late-spawn escape race and the post-reuse stale-stop race.
   - `spawn_group_id` groups sibling delegates launched together so UI/cohorts/budget policies can cancel or inspect a fan-out batch atomically.

### 6.8 Pluggable `IsolationProvider` & `IsolationMux`

```blood
namespace orch.runtime

@derive(Eq, Show)
pub enum IsolationError {
    UnknownProvider { kind: str },
    InvalidPath { path: str, reason: str },
    PrepareFailed { message: str },
    RemoveFailed { message: str },
    Busy { message: str },
}

@derive(Eq, Show, std.Json)
@std.Json(deny_unknown_fields)
pub struct IsolationSpec {
    pub kind: IsolationKind,
    pub base_ref: Option<str>,
    pub project_root: str,
    pub thread_id: ThreadId,
}

@derive(Eq, Show, std.Json)
pub struct IsolationHandle {
    pub kind: IsolationKind,
    pub workspace_root: str,
    pub isolation_ref: Option<str>,
    pub lock_token: Option<str>,
}

pub shareable service IsolationProvider {
    fn supports(kind: IsolationKind) -> bool
    fn prepare(spec: IsolationSpec) -> IsolationHandle fails { IsolationError }
    fn mark_removing(handle: IsolationHandle) -> () fails { IsolationError }
    fn remove(handle: IsolationHandle) -> () fails { IsolationError }
}
```

- **`IsolationMux` & Validation at Command Time (S6-7):** Because Blood has no `dyn`, the host composition root wires built-in providers (`IsolationKind.Shared`, `IsolationKind.GitWorktree`) plus any host-registered `IsolationKind.Host { name }` implementations into one `IsolationMux` layer implementing `IsolationProvider`, and passes the registered list into `StoreWriter` as `OrchestratorConfig.registered_isolation_kinds` data (preserving `orch.store` → `orch.runtime` layering). `DelegateTask` validates `cmd.isolation` against `registered_isolation_kinds` under lock and rejects unregistered/misspelt kinds with `ToolFailureCode.InvalidInput`.
- **Git Worktree Implementation (`orch.extensions`, P2-17):** Uses pure-Blood `std.sys.Process` Git CLI exclusively (zero `pkg/git`, zero `.Env`, zero C FFI): inspects repo/refs via `git rev-parse` / `git worktree list --porcelain` and creates worktrees via `git worktree add --lock --reason "orch:<thread_id>"` (preventing `git worktree prune` from reclaiming active subagent checkouts). Removal is strictly **two-phase**: (1) `mark_removing` updates the worktree lock reason/marker to `orch-removing` and persists `WorktreeCleanup` (`deleted_thread_cleanup = 1`); (2) after `pending_settle_scripts` succeed, `remove` unlocks and removes the worktree. If step 2 fails, the `failed` outbox row is retained forever as a cleanup guard.

### 6.9 Provider-Agnostic MCP Surface (`CoreToolId` + Pluggable `HostTools` Port)

`orch.mcp` layers on vendored Blood `0.0.25` `pkg/mcp` and `pkg/jsonrpc` (`caps: []`) and strictly separates **core orchestration tools** from **host-registered tools** so any host (Zonda, CLI, IDE) can expose domain tools in `tool_search` and `tool_call` without modifying `orch.mcp`:

```blood
namespace orch.mcp

/// Strictly core orchestration tools ONLY (zero host-specific tools baked in).
@derive(Copy, Eq, Hash, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum CoreToolId {
    DelegateTask,
    TaskStatus,
    TaskCancel,
    PendingRequest,
    OrchestratorCapabilities,
    SubmitOutput,
    ToolSearch,
    ToolCall,
}

/// Bitmask controlling visibility in `tools/list` (listing-only hiding).
pub const VIS_ROOT: u32         = 1u32 << 0
pub const VIS_SUBAGENT: u32     = 1u32 << 1
pub const VIS_DEFERRED: u32     = 1u32 << 2
pub const VIS_PLAN_ALLOWED: u32 = 1u32 << 3

/// Closed failure code set returned in structured MCP error envelopes.
@derive(Copy, Eq, Show, std.Json)
@std.Json(rename_all: "snake_case")
pub enum ToolFailureCode {
    InvalidInput,
    UnknownTool,
    UnauthorizedMode,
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
    pub input_schema_json: str,
    pub visibility_mask: u32,
}

@derive(Eq, Show, std.Json)
pub struct ToolFailure {
    pub code: ToolFailureCode,
    pub message: str,
    pub details_json: Option<str>,
}

/// Pluggable host extension port for non-orchestration tools (e.g., Zonda timeline/media/secret tools).
/// Dispatched through the exact same `AuthContext`, visibility, and JSON-guard gates as `CoreToolId`.
pub shareable service HostTools {
    fn descriptors(caller: AuthContext) -> Vec<ToolDescriptor>
    fn invoke(caller: AuthContext, name: str, args_json: str) -> str fails { ToolFailure }
}
```

**Deferred `tool_search` Contract:**
- Tools with `VIS_DEFERRED` are omitted from initial `tools/list` responses to keep agent prompt budgets small (**listing-only hiding**—authorization is enforced identically on direct `tools/call` and `tool_call`).
- `tool_search { query }` searches the union of `CoreToolId` descriptors and `HostTools.descriptors(caller)` (filtered by `VIS_ROOT`/`VIS_SUBAGENT` and caller's `InteractionMode`), returning exact JSON schemas; `tool_call { name, arguments }` enforces JSON byte/depth caps and `AuthContext` before dispatching either to the matching `CoreToolId` handler or `HostTools.invoke(caller, name, args_json)`.

---

## 7. Provider Adapter Protocol & Session Lifecycle

### 7.1 Zero-`dyn` `shareable service`, Request/Event Contracts & `ProviderMux`

T3 Code's provider layer constructs ~40 closures per adapter flavor (`RunExecutionServiceV2StartRootRunInput`, `ProviderAdapterShape`). In Blood `0.0.25` (zero `dyn`, zero stored capturing closures), multi-provider polymorphism is modeled cleanly with:
1. A **`shareable service ProviderAdapter`** port,
2. A **`ProviderMux` layer** (closed `AdapterKind` enum dispatching by `ProviderInstanceId` on `capabilities` / `open_session`, and by `SessionHandleId` on all subsequent session methods) composed at the host root so ACP, Claude, Codex, ReplayFake, and host adapters can all be live simultaneously for cross-provider delegation, and
3. Value-typed `ProviderCapabilities` (non-`Copy` because it embeds open `DriverKind`) + closed `ProviderEvent`, `ProviderError`, and request DTO structs.

```blood
namespace orch.runtime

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

/// Non-Copy because `driver_kind` carries `DriverKind.Unknown(str)`.
@derive(Eq, Show, std.Json)
pub struct ProviderCapabilities {
    pub driver_kind: DriverKind,
    pub native_ref_strength: NativeRefStrength,
    pub model_switch_support: SelectionTransitionSupport,
    pub mode_switch_support: SelectionTransitionSupport,
    pub workspace_switch_support: SelectionTransitionSupport,
    pub supports_steer: bool,
    /// True only if steer emits an explicit provider delivery receipt distinct from RPC ack.
    pub steer_has_delivery_receipt: bool,
    pub supports_mcp_http: bool,
    pub supports_mcp_stdio: bool,
    pub supports_native_child_work: bool,
    pub supports_prepared_compaction: bool,
    pub supports_inject_history: bool,
    pub supports_usage_limit_hints: bool,
    pub supports_elicitation: bool,
    pub close_session_on_stop: bool,
}

@derive(Eq, Show)
pub struct OpenSessionReq {
    pub provider_instance_id: ProviderInstanceId,
    pub thread_id: ThreadId,
    pub provider_thread_id: ProviderThreadId,
    pub model_selection: ModelSelection,
    pub execution_modes: ExecutionModes,
    pub workspace_root: str,
    pub resume_native_thread_ref: Option<str>,
    pub mcp_session_token_env_key: Option<str>,
    pub mcp_session_token: Option<str>,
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
pub struct RuntimeRequestOpenPayload {
    pub request_id: RequestId,
    pub kind: RuntimeRequestKind,
    pub payload_json: str,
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
        input_tokens: i64,
        output_tokens: i64,
        cached_input_tokens: i64,
        context_window_tokens: Option<i64>,
        context_used_tokens: Option<i64>,
    },
    UsageLimitHint { resume_at_ms: i64, reason: str },
    NativeChildWorkSnapshot { active_count: u32, holds_completion: bool, summary_json: str },
    TurnCompleted { stop_reason: Option<str> },
    TurnInterrupted { reason: Option<str> },
    TurnFailed { error: ProviderError },
}

/// Closed dispatch tag for multi-provider `ProviderMux`.
@derive(Copy, Eq, Hash, Show)
pub enum AdapterKind {
    Acp,
    ClaudeCode,
    Codex,
    ReplayFake,
    HostAdapter,
}

pub shareable service ProviderAdapter {
    fn capabilities(instance_id: ProviderInstanceId) -> ProviderCapabilities fails { ProviderError }
    fn open_session(req: OpenSessionReq) -> SessionHandleId fails { ProviderError }
    fn start_turn(
        session: SessionHandleId,
        req: StartTurnReq,
        event_sink: std.sync.Sink<ProviderEvent>,
    ) -> () fails { ProviderError }
    fn steer_turn(session: SessionHandleId, req: SteerTurnReq) -> () fails { ProviderError }
    fn interrupt_turn(session: SessionHandleId, turn_id: ProviderTurnId) -> () fails { ProviderError }
    fn respond_request(session: SessionHandleId, req_id: RequestId, answer_json: str) -> () fails { ProviderError }
    fn switch_model(session: SessionHandleId, sel: ModelSelection) -> () fails { ProviderError }
    fn apply_prepared_compaction(session: SessionHandleId, cut_point: CompactionCutPoint) -> () fails { ProviderError }
    fn close_session(session: SessionHandleId) -> () fails { ProviderError }
}
```

**`ProviderMux` Composition & Dispatch:**
The host composition root (e.g. `apps/zondad/orch` in Zonda, or the test harness in VM tests) instantiates `ProviderMux.Live(registry, adapters)` implementing `ProviderAdapter`:
- On `capabilities(instance_id)` and `open_session(req)`: looks up `ProviderInstanceId` in `ProviderInstanceRegistry` → resolves its `AdapterKind`, delegates to that concrete adapter, and records `SessionHandleId → AdapterKind` in `ProviderMux`'s mutex-protected `std.SecureMap<SessionHandleId, AdapterKind>`.
- On `start_turn`, `steer_turn`, `interrupt_turn`, `respond_request`, `switch_model`, `apply_prepared_compaction`, and `close_session`: looks up `SessionHandleId → AdapterKind` and dispatches directly to the owning adapter (removing the mapping on `close_session`). Multiple providers (e.g., ACP + Claude + Codex) are live simultaneously with zero `dyn`.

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

@budget(max_heap_allocs: 0)
priv fn decision_severity(d: SessionTransitionDecision) -> u8 {
    match d {
        SessionTransitionDecision.Reuse => 0u8,
        SessionTransitionDecision.SwitchModelInSession => 1u8,
        SessionTransitionDecision.RestartAndResume => 2u8,
        SessionTransitionDecision.CreateWithHandoff => 3u8,
        SessionTransitionDecision.Reject { .. } => 4u8,
    }
}

@budget(max_heap_allocs: 0)
priv fn max_severity(a: SessionTransitionDecision, b: SessionTransitionDecision) -> SessionTransitionDecision {
    if decision_severity(b) > decision_severity(a) { b } else { a }
}

@budget(max_heap_allocs: 0)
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

3. **Generation-Fenced Uninterruptible Release (`ProviderSessionManager.ts:1282-1312, 2065-2193`):**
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
4. **Descriptor-Relative Path Containment (`ConfinedFs`, Zero `zonda.*` Dependency, Resolve-Once Root Pinning, S6-4):**
   Any inbound ACP `fs/read_text_file` or `fs/write_text_file` request is handled by the host adapter's `ConfinedFs` primitive (§9.5, declaring `caps: [.Fs, .Libc]` strictly at the host/confined boundary — **never** calling `zonda.doc.verify_existing_child_within_root` from `orch.*`):
   - Canonicalizes a symlinked `workspace_root` **once** at session/project open, then pins the resolved real root path as a `std.os.DirFd` (`O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC`, following Blood `0.0.25`'s `std/sys/fs/tree.blood`).
   - Walks each relative path component without following symlinks and opens/creates the final leaf relative to its pinned parent `DirFd` with `O_NOFOLLOW` (supporting new file creation via nearest-existing-ancestor `mkdirat` + `openat(O_CREAT | O_NOFOLLOW)`). Escaping paths fail closed with JSON-RPC `-32001` permission denied.
5. **Prompt-Dispatch Barrier & Strict Post-Dispatch Non-Retry Rule (S6-2):**
   - **Before** writing `session/prompt` bytes to stdin, the turn worker commits `WriteReq.RecordPromptDispatched` under `PRAGMA synchronous = FULL` (§4.4, §4.6).
   - **Strict Post-Dispatch Non-Retry Rule:** Once `prompt_dispatched_at IS NOT NULL`, **ONLY** an explicit `ProviderError.RefusedBeforePrompt` (explicit JSON-RPC refusal prior to turn execution) may rewind/retry. If the ACP child exits or drops stdio (`ProviderError.TransportClosed` or `ProviderError.OutcomeUnknown`) after `prompt_dispatched_at` was committed and before `PromptAccepted` arrives, the runtime **MUST NEVER** retry—it treats the outcome as `OutcomeUnknown` (reconciling via strong native turn ref if supported, else holding the run with `status = 'queued', queue_held = 1` for explicit user review).
   - If the adapter fails **before** `RecordPromptDispatched` / before writing bytes → `ProviderError.RefusedBeforePrompt` (safe to rewind/retry).
6. **`AcpMcpStdioBridge`:**
   For ACP agents lacking `mcpCapabilities.http`, the adapter attaches an MCP `.Stdio` server pointing to a lightweight stdio-to-orchestrator JSON-RPC relay (`orch-mcp-bridge` / `zondad --mcp-stdio-bridge`) receiving its session credential strictly via **environment variable** (never CLI argv).

### 7.4 Optional Capabilities Distilled from Claude & Codex Adapters

1. **Steer Delivery Receipts != RPC Ack:** Only when `caps.steer_has_delivery_receipt == true` and `ProviderEvent.SteerDelivered` arrives does `turn_items` mark `SteerApplied`; otherwise, if the turn completes without delivery, finalization marks `SteerDeclined` and requeues the steer message via `steer_queue_position`.
2. **Read-Only Native Child Work:** Providers with built-in subagents (Claude `Agent`, Codex `spawn_agent`) report `NativeChildWorkSnapshot { active_count, holds_completion }` without writing orchestrator `delegated_tasks` rows; `workState` treats `holds_completion == true` as `WaitingForChildren` while keeping native children read-only to `task_cancel`.
3. **Prepared Compaction Cut-Point Validation:** Before `apply_prepared_compaction` commits, the adapter validates that `CompactionCutPoint` aligns with a safe provider message boundary (never slicing between a `ToolCall` and its `ToolResult`).
4. **Usage-Limit Hints:** `ProviderEvent.UsageLimitHint { resume_at_ms }` terminates the limited run cleanly and arms a linked continuation run via `DueHintScheduler` (see §8.2).
5. **Fail-Closed Elicitation:** If an adapter emits an `Elicitation` schema request when `caps.supports_elicitation == false` or outside an authorized interactive session, the adapter responds immediately with a structured decline rather than hanging the turn.

---

## 8. Crash Recovery, Restart Continuation, Checkpointing & Context Handoff

### 8.1 Ordered Startup Gate & Complete Run-Recovery State Matrix

No external RPC/UI traffic or outbox worker lane starts until the **Ordered Startup Gate** completes synchronously in this exact sequence (`ProviderRuntimeRecoveryService.ts:568-605, 760, 830, 1431-1444`):

1. **Open `bsqlite` + Verify Migrations + Inject `std.crypto.SipKey`:** Open via `Database.open_writer_with_key(path, scratch, sip_key)` (key generated by host via `std.crypto.SipKey.random()`, or fixed key in tests), verify `schema_version`, read `last_clean_shutdown_at`, then clear `last_clean_shutdown_at = NULL` inside `db.transaction_immediate` (recording `was_clean_shutdown: bool`).
2. **Step 1a — `reconcileAfterProcessLoss(now_ms)` (MUST RUN FIRST):**
   - Cancel **both `pending` AND `running`** rows of the 7 `PROCESS_BOUND` effect kinds (`status IN ('pending', 'running') → 'cancelled', completed_at = now_ms, last_error = 'process_loss'`).
   - Requeue all `running` rows of the 11 `REPLAY_SAFE` effect kinds (`running → pending, claimed_at = NULL, available_at = now_ms`).
   - **Runtime Request Triage (`ProviderRuntimeRecoveryService.ts:830`):**
     - `Approval`, `Elicitation`, and `SecretRequest` rows in `status = 'pending'` → `status = 'expired', response_mode = 'not_resumable'` (ephemeral live session/secret handles are gone; secrets must be requested again).
     - `UserQuestion` rows in `status = 'pending'` → **remain `status = 'pending'` with `response_mode = 'message'`** so the user's answer is preserved across restart and delivered as the thread's next queued turn input!
3. **Step 1b — Upgrade Stranded `mode: "wait"` Delegated Tasks (P1-17):**
   - Upgrade **every** undelivered `delegated_tasks` row with `completion_wake = 'settled_only' AND completion_delivery = 'pending'` to `completion_wake = 'always'`. For any that already reached terminal status (`WorkState.ResultAvailable` on child), immediately trigger cohort claim/delivery onto the parent thread.
4. **Step 2 — Complete Active-Attempt Recovery Matrix (B1: Zero Double-Send, Earlier-Attempt Guard & Dedupe):**
   For every non-terminal active run (`status IN ('starting', 'running')`), inside the **same atomic transaction**:
   - **Pre-Step (MANDATORY, B1):** Before applying any matrix row below for `run_id`, cancel **all** unsettled (`pending` + `running`) `Turns` effects belonging to that `run_id` (`UPDATE effect_outbox SET status = 'cancelled', completed_at = ?1, last_error = 'recovery_superseded' WHERE run_id = ?2 AND lane = 'turns' AND status IN ('pending', 'running')`), removing any surviving requeued `ProviderRuntimeContinue` so a held or superseded run can NEVER execute a stale continue later!
   - **Attempt Classification Rule (B1):** Inspect `runs.active_attempt_id` **AND** check whether **any earlier attempt** of `run_id` has `prompt_dispatched_at IS NOT NULL`:
     - If `active_attempt` has `prompt_dispatched_at IS NULL` (or is `None`), **AND any earlier attempt** of `run_id` had `prompt_accepted == 1` → **NEVER** use Row 2 (`ProviderTurnRestart`)! Classify the run under Row 4 (accepted attempt continuation) using that earlier accepted attempt.
     - If `active_attempt` has `prompt_dispatched_at IS NULL` (or is `None`), **AND any earlier attempt** of `run_id` had `prompt_dispatched_at IS NOT NULL && prompt_accepted == 0` → **NEVER** use Row 2 (`ProviderTurnRestart`)! Classify the run under Row 3 (unknown-outcome hold/reconcile) using that earlier dispatched attempt.
     - Only when **NO** attempt of `run_id` has ever committed `prompt_dispatched_at IS NOT NULL` may Row 2 (`ProviderTurnRestart`) run!

   | Row | Run `status` | Effective Attempt State (`active_attempt` + earlier-attempt dispatch check) | Recovery Action (Atomic TX, after cancelling unsettled `Turns` effects of `run_id`) |
   |---|---|---|---|
   | 1 | `Starting` or `Running` | `interrupt_requested == 1` (any attempt state) | Finalize run `Interrupted`, abandon partial attempt, emit `InterruptResult`, wake parent cohort if subagent. (Never resend a stopped run!) |
   | 2 | `Starting` or `Running` | Active attempt is `None` OR `prompt_dispatched_at IS NULL`, **AND NO earlier attempt of `run_id` has `prompt_dispatched_at IS NOT NULL`** *(never crossed to provider)* | If `user_authored && !was_clean_shutdown && !has_unclaimed_shutdown_resend`: hold for user review (`status = 'queued', queue_held = 1`). Otherwise if `restart_resend_count < MAX_RESENDS` (`3`): clear `has_unclaimed_shutdown_resend = 0`, increment `restart_resend_count`, rewind `status = 'starting', started_at = NULL, active_attempt_id = NULL`, abandon partial attempt, enqueue `ProviderTurnRestart` (`Turns`, `dedupe_key = "restart:" + run_id`). If `restart_resend_count >= 3`: finalize `Failed("max_resends_exceeded")`. |
   | 3 | `Starting` or `Running` | Active attempt (or latest dispatched earlier attempt) has `prompt_dispatched_at IS NOT NULL` AND `prompt_accepted == 0` *(outcome unknown!)* | **Never blindly resend.** If provider exposes a strong `native_turn_ref` that reconciles the turn, adopt/continue; otherwise hold for explicit user review (`status = 'queued', queue_held = 1`, abandon partial attempt, emit `OutcomeUnknownHeldNotice`, zero `Turns` effect enqueued). |
   | 4 | `Starting` or `Running` | Active attempt (or earlier attempt) has `prompt_accepted == 1` *(covers BOTH `Running` AND a `Starting` run that crashed a second time before/after allocating a continue attempt!)* | Increment `process_loss_count += 1` iff `!was_clean_shutdown`. Resumable iff ALL hold: (1) `thread.native_ref_strength == Strong` & `native_thread_ref.is_some()`, (2) `!thread.stop_requested`, (3) `process_loss_count <= MAX_CONTINUATION_CHAIN` (`3`). If resumable: set `status = 'starting'` (keeping prior attempt marked `abandoned` and allocating next attempt on dispatch), enqueue `ProviderRuntimeContinue` (`Turns`) with deterministic **`dedupe_key = "continue:" + run_id`** (matching `ux_effect_outbox_dedupe_unsettled` so two continues can never coexist). Else: finalize `Failed("process_loss_unresumable" | "continuation_budget_exceeded")`, settle lost tool calls via CAS, wake parent cohort. |

   - **Execution-Time Guard (B1):** When a `Turns` worker executes `ProviderTurnStart`, `ProviderTurnRestart`, or `ProviderRuntimeContinue`, it verifies inside its attempt-allocation/dispatch TX that **`run.status == Starting && run.queue_held == 0 && (entry.attempt_id matches run.active_attempt_id)`**; otherwise it settles as a stale no-op without contacting the provider.
5. **Step 3 — Re-Arm Usage-Limit Timers & Mandatory Two-Way Post-Recovery Assertion (B1):**
   - Do **not** resume any thread whose `threads.usage_limit_resume_at > now_ms`—simply seed `DueHintScheduler` with `usage_limit_resume_at` so parked threads wait out their rate limit without burning continuation budget (their `work_state` remains `WorkState.Working`, B6).
   - Rebuild `effect_runnable_heads` (both thread-scoped and threadless) and `threads.work_state` across recovered threads.
   - **Mandatory Two-Way Post-Recovery Assertion (before opening lanes, B1):**
     1. Assert `0` runs remain in `status = 'running'`.
     2. For **every** run with `status = 'starting'`, assert **exactly `1`** unsettled (`status IN ('pending', 'running')`) effect in `{'provider_turn_start', 'provider_turn_restart', 'provider_runtime_continue'}` exists in `effect_outbox` for that `run_id`.
     3. For **every** run with `status != 'starting'` (including `queued` with `queue_held = 1` and all terminal statuses), assert **exactly `0`** unsettled effects in `{'provider_turn_start', 'provider_turn_restart', 'provider_runtime_continue'}` exist in `effect_outbox` for that `run_id`.
     Fail startup loudly if any check fails.
6. **Step 4 — Seed `DueHintScheduler` & Start Scopes 0–3:**
   Query earliest due timestamp across `effect_runnable_heads`, `threads.usage_limit_resume_at`, and `pending_settle_scripts`, start `DueHintScheduler`, start the 4 outbox worker lanes, and open external RPC/MCP intake.

### 8.2 Usage-Limit Auto-Resume (End Run + Linked Continuation Run, B6)

Matching T3 (`ProviderRuntimeRecoveryService.ts:767+`), a usage-limited run does **not** stay `Running` and block its thread or `ux_runs_active_per_thread` for hours:
- **On `ProviderEvent.UsageLimitHint { resume_at_ms }`:** Under thread lock (`ProviderBatchUnit.RecordUsageLimitHint`), end the limited run cleanly (`status = 'interrupted', stop_reason = 'usage_limited'`), persist `threads.usage_limit_resume_at = resume_at_ms` and `threads.usage_limit_source_run_id = run_id`, keep `threads.work_state = WorkState.Working` (B6 — never reporting a parked child as `ResultAvailable`!), and notify `DueHintScheduler` (`version += 1`, `wake_ch.try_send(())`).
- **On Due Dispatch (`now_ms >= resume_at_ms`):** Acquire thread lock and send `WriteReq.DispatchDueUsageLimit`: verify `thread.status == Active && !thread.stop_requested && thread.usage_limit_resume_at <= now_ms`, atomically clear `usage_limit_resume_at = NULL`, and enqueue a **linked continuation run** (`status = 'queued', queue_held = 0, queue_lane = Notification, created_at_stop_epoch = thread.stop_epoch, usage_limit_continuation_of_run_id = source_run_id`) which drains normally through `Turns` (keeping `work_state = Working` with zero gap). If the user interrupted, cancelled, or sent a manual message while parked, clearing `usage_limit_resume_at` makes the due tick a safe no-op.
- **On Restart While Parked:** Step 3 of startup recovery sees `usage_limit_resume_at > now_ms`, keeps `work_state = Working`, skips immediate resumption, and re-arms `DueHintScheduler`—zero continuation-budget burn and zero rate-limit storms across 30 parked children.

### 8.3 Pluggable `CheckpointProvider` & `CheckpointMux` (Two-Phase Capture & All-or-None Restore)

```blood
namespace orch.runtime

@derive(Eq, Show)
pub enum CheckpointError {
    UnknownProvider { kind: str },
    NotIsolated { workspace_root: str, reason: str },
    CaptureFailed { message: str },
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

@derive(Eq, Show, std.Json)
pub struct CheckpointRef {
    pub checkpoint_id: CheckpointId,
    pub provider_kind: CheckpointProviderKind,
    pub external_ref: str,
}

pub shareable service CheckpointProvider {
    fn supports(kind: CheckpointProviderKind) -> bool
    /// Phase 1 (pre-turn baseline): fast capture before provider edits files.
    fn capture_baseline(scope: CheckpointScope) -> CheckpointRef fails { CheckpointError }
    /// Phase 2 (post-turn capture): runs off-lock on `Housekeeping` lane after run ends.
    fn capture_post_turn(scope: CheckpointScope, baseline: CheckpointRef) -> Option<CheckpointRef> fails { CheckpointError }
    /// All-or-none restore across one or more scopes (e.g. parent + worktree or multi-file doc).
    fn restore_all(targets: Vec<CheckpointRef>) -> () fails { CheckpointError }
    /// Pin/unpin so provider retention pruning never evicts active baselines.
    fn set_pinned(target: CheckpointRef, pinned: bool) -> () fails { CheckpointError }
}
```

**Core Checkpointing Invariants:**
1. **`CheckpointMux` Composition:** The host composition root wires built-in checkpoint providers (`CheckpointProviderKind.Noop`, `CheckpointProviderKind.GitRef`) plus any host-registered `CheckpointProviderKind.Host { name }` into `CheckpointMux` implementing `CheckpointProvider`.
2. **Two-Phase Capture & Failure Settlement:** Baseline is captured before the provider turn executes; post-turn capture runs **off the thread lock** on the `Housekeeping` lane (`CheckpointCapture` effect) while the completed run holds `awaiting_checkpoint_capture = 1`. The thread's queue drain waits until `awaiting_checkpoint_capture == 0` so the next turn's baseline never races the prior turn's capture (`Orchestrator.ts:21422-21441`). If `CheckpointCapture` exhausts retries, §5.4's atomic terminal failure handler clears `awaiting_checkpoint_capture = 0` and triggers queue drain so the thread never wedges.
3. **Rollback Isolation (`isCheckpointRestoreIsolated`):** Before executing `RollbackThread { restore_files: true }`, the orchestrator verifies that no **other** active thread shares the same mutable `workspace_root` (unless isolated in its own worktree or snapshot scope). If another active thread shares the workspace, file restore fails with `CheckpointError.NotIsolated` (chat-only `restore_files = false` remains allowed and bypasses `CheckpointCapture`).
4. **All-or-None Multi-Scope Restore:** `restore_all` validates every target reference exists and stages/verifies before mutating the workspace; if any scope fails validation, zero scopes are rolled back.
5. **Built-In Git Refs Implementation (`orch.extensions`):** Stores hidden refs under `refs/orch/checkpoints/<thread_id>/<checkpoint_id>` (zero impact on user branches or `git status`). Host-specific snapshot adapters (e.g. Zonda's `Host { name: "zonda_snapshot" }` wrapping `pkg/snapshots`) live strictly in the host layer (§11.5).

### 8.4 Reserve-Before-Read Compaction & Two-Phase Crash-Safe Context Handoff

1. **Reserve-Before-Read Background/Idle Compaction:**
   - When `context_used_tokens / context_window_tokens >= compaction_threshold` (e.g. 80%) and the thread is idle (or between runs), compaction **first reserves** a `compaction_in_progress` marker in SQLite under the thread lock (preventing concurrent runs from mutating the cut-point range), then releases the lock while summarizing turns off-lock, and finally commits `compacted_through_run_id` + `CompactionBoundary` item inside a CAS transaction verifying no rollback invalidated the cut-point.
2. **Immutable `fork_run_ids_json` Membership & Compaction Retirement:**
   - When a thread is forked (`ThreadKind.Forked`), `threads.fork_run_ids_json` captures the immutable list of ancestor `RunId`s visible to the fork at fork time.
   - Compaction on the parent thread retires old turns *for the parent* (`compacted_through_run_id`) without deleting or mutating runs still pinned by any child fork's `fork_run_ids_json`.
3. **Two-Phase Crash-Safe Context Handoff Delivery Ledger:**
   Whenever `decideProviderSessionTransition` returns `CreateWithHandoff` (switching provider/model/continuation key):
   - **Phase 1 (Durable Reserve):** Inside the turn-start transaction, insert `context_handoffs` with `status = 'pending'` **before** calling `adapter.open_session` or injecting summary text into the prompt.
   - **Phase 2 (Inject & Consume):** Once the new session opens, mark `status = 'injected'`; once `PromptAccepted` arrives for that attempt, mark `status = 'consumed'` atomically with `prompt_accepted = 1`.
   - **Crash / Start-Failure Recovery:** If the process crashes or start fails before `PromptAccepted`, recovery finds the `pending`/`injected` handoff by `HandoffId` (never object identity!), transitions it to `restored`, and re-attaches it to the next attempt so conversation context is never silently dropped.

### 8.5 Optional Workflows Extension Layer (Cleanly Outside Core)

Distilled from Slice 20, durable multi-step Workflows live strictly in `orch.extensions` (never in `orch.core` or `orch.runtime`):
- **Schema (extension migration `ext_workflows_v1`):** Two `STRICT, WITHOUT ROWID` tables: `workflows (workflow_id, status, version, state_json, ...)` and `workflow_activities (workflow_id, idempotency_key, step_id, status, result_json, PRIMARY KEY (workflow_id, idempotency_key))`.
- **Deterministic IDs & Replay:** Every activity ID is computed deterministically via SHA-256 over `(workflow_id, step_name, ordinal)`. Completed activities replay their stored `result_json` directly from the journal without re-invoking side effects or re-spawning subagents.
- **Optimistic SQL CAS:** Workflow state transitions execute `UPDATE workflows SET status = ?1, version = version + 1, state_json = ?2 WHERE workflow_id = ?3 AND version = ?4 RETURNING version` (drained to `Done`/`finish`), eliminating lost updates without coupling workflow DSLs into the thread/run engine.

---

## 9. Security & Threat Model

### 9.1 Server-Verified `AuthContext`, Default-Deny Authorization & Mode Ceilings

Authority comes **strictly from server-verified `AuthContext`** constructed from the authenticated host/UI session or MCP bearer token—**never** from wire command fields (`T3/DispatchModeLimit.ts:26-29`):
1. **Principal & Wire-Surface Separation:**
   - `Principal.Agent` callers may invoke **only** the narrowed `AgentCommand` enum (`DelegateTask`, `CancelDelegatedTask`, `SubmitRunOutput`, `AnswerUserQuestion`) and read-only queries; `parent_thread_id`, `parent_run_id`, and `root_thread_id` are bound strictly from `caller.principal` (never read from wire JSON). Agents cannot call `CreateThread` with arbitrary `ThreadKind`, cannot call `UpdateThreadMeta` to raise `execution_modes` or ceilings, and cannot supply `max_runtime_mode` on the wire.
   - `RuntimeRequestKind.Approval` and `RuntimeRequestKind.SecretRequest` may be answered **exclusively by `Principal.Human`** (enforced under lock from `AuthContext`). Parent agent models can answer **only** `RuntimeRequestKind.UserQuestion` on their own or descendant threads via `pending_request`.
2. **Monotonic Mode Ceiling Inheritance (`delegatedTaskModes.ts:14-90`):**
   - When parent thread `P` (effective ceiling `C_p`, current mode `M_p`, server `AuthContext` ceiling `C_auth`) spawns child `K` with requested mode `M_req`:
     - Effective child ceiling `C_k = min_rank(C_auth, C_p, M_p)`.
     - If `M_req` is present and `rank(M_req) > rank(C_k)` → **refuse** under thread lock (`CommitOutcome.RejectedWithoutReceipt`, `ToolFailureCode.UnauthorizedMode`).
     - Same monotonic rule applies to `InteractionMode` (`Plan (0) < Default (1)`): a `Plan`-mode parent can never spawn a `Default`-mode writer child.
3. **Answers Judged by Asking Turn's `startedModes` (`Orchestrator.ts:14305-14322`):**
   - Every `RuntimeRequestProjection` snapshots `asking_started_modes` when created.
   - When `AnswerRuntimeRequest` (or `AnswerUserQuestion`) arrives, the guard verifies `rank(asking_started_modes.runtime_mode) <= rank(caller.runtime_mode_ceiling)` (and `<=` thread ceiling). Widening a thread's mode *after* a restricted turn asked a question does not retroactively escalate that request's authority.
4. **Depth, Fan-Out & Launch Admission Caps (Aligned Configurable Defaults):**
   - `MAX_DELEGATION_DEPTH = 4` (enforced via `parent.delegation_depth + 1 <= max_depth`).
   - `MAX_ACTIVE_CHILDREN_PER_PARENT = 32`, `MAX_ACTIVE_DESCENDANTS_PER_ROOT = 64` (default caps sized to accommodate 30-way parallel fan-out + nested depth-3 chains; hosts may tighten or enable queueing excess launches in `Pending`). Combined with per-account `DelegateLaunchAdmission` (§5.3) to prevent cold-start rate-limit storms.
   - Optional per-root token/turn budget enforced before admitting queued child runs.
5. **Cross-Thread Access Isolation:**
   - A caller authenticated for `caller_thread_id` may read/cancel/answer `UserQuestion` on **only** tasks/threads where `delegated_tasks.parent_thread_id == caller_thread_id` (or descendants within the same `root_thread_id` when authorized). Arbitrary `ThreadId` or `TaskId` probing across projects or sibling roots fails with `TaskNotFound` / `ThreadNotFound` (no existence oracle).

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

### 9.3 Zero-DB Secret Delivery (`SecretVault`, `SecretDeliveryChannel`) & Stateful Streaming Redaction (`StreamRedactor`) (B10, S6-5, S6-6)

1. **Secrets Never Enter SQLite (`SecretVault` + `SecretDeliveryChannel`, B10, S6-5):**
   - Plaintext answers to `RuntimeRequestKind.SecretRequest` are **never** written to `runtime_requests.answer_json`, `effect_outbox.payload_json`, `orchestration_events`, `turn_items`, `command_receipts`, or `CommandOutputHub`.
   - **Exact Deposit & In-Memory Resolution Flow (S6-5):**
     1. Host/UI calls `SecretDeliveryChannel.deposit_secret_answer(caller, command_id, thread_id, request_id, label, plaintext, now_ms)`: verifies `caller.principal is Principal.Human`, registers `plaintext` into the in-memory `SecretVault` under a freshly generated one-time `SecretHandleId` (and auto-registers `plaintext` with the thread's `StreamRedactor`), then commits `Command.AnswerRuntimeRequest { command_id, thread_id, request_id, answer_json: '{"secret_handle_id":"sec_...","label":"..."}' }` containing **only** opaque handle metadata.
     2. When the `Control` lane worker executes `RuntimeRequestRespond` for a `SecretRequest`, it parses `secret_handle_id`, consumes the plaintext **once** via `SecretVault.take_once(handle_id, now_ms)`, and passes the plaintext directly in memory to `ProviderAdapter.respond_request(session, req_id, plaintext_payload)` without ever logging or persisting it.
     3. On process restart, ephemeral in-memory `SecretVault` entries are gone; any pending `SecretRequest` transitions to `Expired` (`response_mode = 'not_resumable'`) and must be requested again.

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

   struct SecretEntry {
       label: str,
       plaintext: str,
       expires_at_ms: i64,
       consumed: bool,
   }

   /// In-memory one-time secret vault (never persisted to SQLite; wrapped in Shared<Mutex<...>>, B10).
   pub struct SecretVault {
       entries: std.SecureMap<SecretHandleId, SecretEntry>,
       default_ttl_ms: i64, // default 300_000 (5 min)
   }

   pub fn SecretVault.new(sip_key: std.crypto.SipKey, default_ttl_ms: i64) -> SecretVault { ... }
   pub fn SecretVault.deposit(
       mut v: SecretVault,
       handle: SecretHandleId,
       label: str,
       plaintext: str,
       now_ms: i64,
   ) -> () fails { SecretVaultError } { ... }
   /// Consumes and removes plaintext on first delivery (fails `AlreadyConsumed` / `HandleExpired` otherwise).
   pub fn SecretVault.take_once(
       mut v: SecretVault,
       handle: SecretHandleId,
       now_ms: i64,
   ) -> str fails { SecretVaultError } { ... }
   pub fn SecretVault.revoke_all(mut v: SecretVault) { ... }

   /// Canonical host/UI entrypoint for answering `RuntimeRequestKind.SecretRequest` (B10, S6-5).
   pub struct SecretDeliveryChannel {
       vault: std.sync.Shared<std.sync.Mutex<SecretVault>>,
       // Holds write handle to dispatch opaque `Command.AnswerRuntimeRequest` after deposit.
   }

   pub fn SecretDeliveryChannel.deposit_secret_answer(
       ch: SecretDeliveryChannel,
       caller: AuthContext,
       command_id: CommandId,
       thread_id: ThreadId,
       request_id: RequestId,
       label: str,
       plaintext: str,
       now_ms: EpochMs,
   ) -> SecretHandleId needs { std.tasks.Tasks, std.sys.Random } fails { SecretVaultError, StoreError } { ... }
   ```

2. **Stateful Streaming Longest-First Redaction (`StreamRedactor`, B10, S6-6):**
   - **Full Field Coverage (S6-6):** `StreamRedactor` redacts **every** text and payload surface before it enters `ProviderCommitBatch`, `CommandOutputHub`, `orchestration_events`, or error columns: `ProviderEvent.TextDelta`, `ToolCallStarted.args_json`, `ToolCallOutputChunk`, `ToolCallFinished.summary_json`, `RuntimeRequestOpened.payload_json`, `last_error`, and `failure_message`.
   - **Minimum Length, Derived Encodings & Base64 3-Alignment Note (S6-6):** Active secret literals (`len >= 6` bytes; registering a secret `< 6` bytes emits an explicit audit warning and is refused so short tokens don't corrupt output) automatically register:
     1. Raw UTF-8 literal,
     2. Percent/URL-encoded form,
     3. Standard base64 & URL-safe base64 at **offset 0** (full encoded string), AND
     4. **Base64 3-byte-alignment interior cores (offsets 1 and 2, S6-6):** for any secret `>= 9` bytes, also compute base64(`"A" + secret`) and base64(`"AA" + secret`), strip the leading/trailing alignment-dependent 4-char blocks, and register the stable interior base64 core substrings so a secret embedded at arbitrary byte alignment inside a larger base64 blob is still redacted. *(Shorter 6–8 byte secrets rely on offset-0 base64 and emit an audit note documenting base64 alignment limits.)*
     All registered needles are sorted by **descending byte length** (`max_needle_len` tracked across the active set).
   - **Cross-Chunk Boundary Holdback:** Every active stream (`(attempt_id, item_id)` and `(thread_id, call_id)`) owns a `StreamRedactor` instance that scans `tail_holdback + incoming_chunk` in a **single pass** (greedy longest-match-first → `[REDACTED:<label>]`), emits the safe prefix snapped at `str.floor_char_boundary`, and **holds back the trailing `max_needle_len - 1` bytes** until the next chunk or `flush_eof()`. Complete strings (`args_json`, `summary_json`, `payload_json`, `last_error`) call `redact_complete_str`.

   ```blood
   namespace orch.core

   @derive(Eq, Show)
   pub struct RedactionNeedle {
       pub label: str,
       pub needle: str,
   }

   /// Stateful cross-chunk secret redactor (`orch.core`, zero I/O, B10, S6-6).
   /// `@budget(max_heap_allocs: 0)` on the no-secret fast path (`needles.is_empty()`).
   @derive(Eq, Show)
   pub struct StreamRedactor {
       /// Sorted strictly by descending `needle.len()`.
       needles: Vec<RedactionNeedle>,
       max_needle_len: u64,
       tail_holdback: str,
   }

   pub fn StreamRedactor.new() -> StreamRedactor { ... }
   /// Registers raw, percent-encoded, and 3-alignment base64 variants (`len >= 6` required).
   pub fn StreamRedactor.register_secret(mut r: StreamRedactor, label: str, secret: str) -> bool { ... }
   /// Feeds a streaming chunk and returns the redacted safe prefix (holding back `max_needle_len - 1` bytes).
   pub fn StreamRedactor.push_chunk(mut r: StreamRedactor, chunk: str) -> str { ... }
   /// Flushes remaining `tail_holdback` at stream EOF.
   pub fn StreamRedactor.flush_eof(mut r: StreamRedactor) -> str { ... }
   /// One-shot redaction for complete JSON/error fields (`args_json`, `summary_json`, `payload_json`, `last_error`).
   pub fn StreamRedactor.redact_complete_str(r: StreamRedactor, text: str) -> str { ... }
   ```

### 9.4 Pre-Decode JSON Byte/Depth Caps & Recursive `@std.Json(deny_unknown_fields)` Policy

Before invoking any JSON parser on untrusted bytes, `orch.core.json_guard` scans the raw UTF-8 slice in O(n) with zero heap allocation to enforce:
- **Byte cap:** `<= 2 MiB` for RPC/MCP command envelopes, `<= 64 KiB` for `output_schema_json`, `<= 4 MiB` for provider frames.
- **Nesting depth cap:** `<= 64` brackets/braces (preventing stack-overflow DoS on maliciously nested `[[[[...`).

#### Explicit `@std.Json(deny_unknown_fields)` Policy Table

**Recursive Rule:** `@std.Json(deny_unknown_fields)` MUST be applied to **every** struct and enum reachable from `Command`, `AgentCommand`, MCP tool arguments, and config files—including nested value structs (`ModelSelection`, `ExecutionModes`, `IsolationKind`, `IsolationSpec`, `CheckpointProviderKind`, etc.)—enforced by one unknown-field rejection unit test per reachable wire type (§10.4).

| Boundary | Struct / Payload Family | `@std.Json(deny_unknown_fields)`? | Rationale |
|---|---|---|---|
| **Untrusted RPC / CLI / UI Commands** | `Command`, `AgentCommand`, and **all nested structs** (`ModelSelection`, `ExecutionModes`, `IsolationKind`, etc.) | **YES (Recursive Strict)** | Reject typos, smuggled privilege fields, and unknown nested keys loudly. |
| **Untrusted MCP Tool Inputs** | `delegate_task`, `task_status`, `task_cancel`, `pending_request`, `tool_search`, `tool_call` args + nested DTOs | **YES (Recursive Strict)** | Prevent prompt-injected agents from smuggling undocumented arguments; return `ToolFailureCode.InvalidInput`. |
| **Trusted Local Config** | `ProviderInstanceConfig`, `OrchestratorConfig`, `IsolationConfig` + nested structs | **YES (Recursive Strict)** | Catch operator config typos at startup instead of silently ignoring security limits. |
| **Dynamic `submit_output` Payload** | Agent-supplied `output_json` | **NO (Runtime Validator)** | Validated against runtime `output_schema_json` (unsupported schema keywords rejected at creation time per §6.5). |
| **Persisted Events & Projections** | `orchestration_events.payload_json`, `threads.payload_json`, `runs.payload_json`, `turn_items.payload_json` | **NO (Permissive + Versioned + `Unknown` variants)** | Rolling upgrades/downgrades must decode rows written by newer binaries without losing unknown fields (`EventSink.ts:342-364`). |
| **Third-Party Provider Wire Frames** | ACP `session/update`, Claude/Codex NDJSON events, MCP tool results | **NO (Permissive `std.json.Value`)** | Upstream providers routinely add fields/event kinds; strict decoding would brick live turns. |

### 9.5 Blood-Specific Hardening Primitives & Race-Free `ConfinedFs`

- **HashDoS Defense:** All maps indexed by untrusted keys (MCP tool names, JSON object properties in schema validation, `call_id`, `client_request_id`, `ProviderInstanceId`, `EffectId`, `SessionHandleId`) use `std.SecureMap.with_key(rng_key)` backed by explicit `impl std.SipHash` on all ID newtypes (§3.1)—never unseeded `Map`.
- **Removal-Order Preservation:** Any map where iteration/eviction order must survive `.remove()` (e.g., `ShellChangeLog` LRU, `RunMetrics` 4,096-entry dedup FIFO, `ProviderCommitBatch` coalescing order) uses `std.OrderedMap` or explicit `(VecDeque, SecureMap)`—never `std.SecureMap` alone (whose `.remove()` is swap-removal).
- **Race-Free Descriptor-Relative Path Confinement (`ConfinedFs`, B10, S6-4 — Zero `zonda.doc` Dependency):**
  - Never import `zonda.doc.verify_existing_child_within_root` into `orch.*`, and never check-then-open by string path (vulnerable to symlink-swap TOCTOU races and unable to create new files).
  - **Capability Boundary (S6-4):** Because descriptor-relative `std.os.DirFd` / `openat` / `mkdirat` requires `caps: [.Fs, .Libc]`, `ConfinedFs` lives strictly in the host adapter (`apps/zondad/orch`) or an opt-in `orch.confined_fs` wrapper package declaring `caps: [.Fs, .Libc]`—keeping `orch.extensions` free of `.Libc`.
  - **Symlinked Workspace Root Resolve-Once Rule (S6-4):** Calling `open(workspace_root, O_DIRECTORY | O_NOFOLLOW)` directly fails whenever a legitimate workspace root lies beneath an OS symlink (e.g., `/var -> /private/var`, `/tmp -> /private/tmp`, or Nix/worktree symlinks). Therefore `ConfinedFs.open_root(workspace_root)` canonicalizes `workspace_root` **once** at session/project open (resolving symlinks in the configured root itself), then pins the resulting canonical real directory path with `O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC`. Every subsequent relative component walk stays strictly `O_NOFOLLOW`:
    1. Reject empty paths, NUL bytes, absolute paths outside the canonical root, and `.` / `..` traversal components.
    2. Walk intermediate directory components one-by-one using descriptor-relative `openat(dir_fd, comp, O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)`, opening the final leaf name relative to the pinned parent `dir_fd` with `O_NOFOLLOW` (no trailing slash).
    3. For **creating new files** (`write_text` where leaf or trailing subdirectories do not yet exist): walk to the nearest existing ancestor inside root, create missing subdirectories via `mkdirat` + `openat(O_DIRECTORY | O_NOFOLLOW)`, and open the new leaf via `openat(O_CREAT | O_NOFOLLOW)`.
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

### 10.1 Dual-Profile Verification Harness (VM Seeded + Native PoolTasks & File-Backed WAL)

Verification uses **two complementary test profiles** matching Blood `0.0.25`'s verified execution semantics (`docs/guide/concurrency.md`, `std/test/memfs.blood:133`, `std/sim/env.blood:342`, `std/tasks.blood:1929`, `bsqlite/memory.blood:41-70`):

1. **Profile A — Deterministic Seeded VM Harness (`blood test --engine vm --seeds 64` ONLY):**
   - Uses verified Blood `0.0.25` layers: `std.tasks.Tasks.Deterministic`, `std.tasks.SimClock` (no-arg layer starting at epoch; or `std.sim.SimClockStore` + `ClockCtrl` when setting a specific wall base via `set_wall_base`), and `std.sys.MemFs()`.
   - Opens `:memory:` `bsqlite` with a fixed deterministic `std.crypto.SipKey` (`Database.open_memory_rw_with_key(TEST_SIP_KEY)`), routing reads through `StoreWriter` (`WriteReq.ReadOnWriter`) because `:memory:` connections are strictly private per handle (§4.6).
   - **Important:** Seeded interleaving tests **must** run under `--engine vm` (natively, `Tasks.Deterministic` runs forks inline and `SimClock` stays at zero).
   ```blood
   test "30-way parallel delegation + crash recovery is deterministic" {
       provide {
           std.tasks.Tasks.Deterministic,
           std.tasks.SimClock,          // or std.sim.SimClockStore + ClockCtrl.set_wall_base(...)
           std.sys.MemFs(),
           ProviderMux.ReplayFake(fixture_script),
           IsolationMux.InMemory(),
           CheckpointMux.InMemory(),
           HostTools.Empty(),
       } {
           // Compiler-verified B2 shape (`@inline OrchestratorRuntime.run` hosts Scopes 0..3;
           // `rt.shutdown` signals Scope 3 only; scope `defer` blocks drain inside-out cleanly).
           let final_state = OrchestratorRuntime.run(test_config_memory(), TEST_SIP_KEY) { rt =>
               // Advance virtual clock deterministically; verify DB + stream invariants
               ...
               rt.shutdown(5_000u64)
               WorkState.ResultAvailable
           }
           assert final_state == WorkState.ResultAvailable
       }
   }
   ```
2. **Profile B — Mandatory Native (`std.tasks.PoolTasks`) & File-Backed WAL Suite:**
   - Runs natively (real OS threads, real temp directory on `std.sys.SystemFs`, **never relying on unverified WAL over `MemFs`**) to test behaviors that VM fibers or `:memory:` cannot exercise:
     - **Cancellation & Drain Suite:** nested Scopes 0–3 inside-out shutdown with a **full `StoreWriter` `Channel<WriteReq>`**, `std.tasks.race` per-effect cancellation, `defer` uninterruptible session release, priority ACP `Interrupt`/`Close` slot under a saturated 32-entry command channel.
     - **File-Backed WAL & Reader-Pool Suite:** 1 RW + 4 RO `bsqlite` connections (`Database.open_writer_with_key` + `Database.open_with_key`), snapshot isolation under concurrent writes, `wal_autocheckpoint = 0` + explicit `PASSIVE`/`FULL`/`TRUNCATE` checkpoints, `synchronous = FULL` prompt-dispatch barrier, and poisoned-pager / ambiguous-`COMMIT` close-and-reopen recovery.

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
| **Nested Inline `mode: "wait"` Success (B4)** | Parent (itself a delegated child) calls `delegate_task(mode: "wait")` and grandchild returns inline within `timeout_ms` (followed by a process restart) | `AcknowledgeWaitTask` commits `Pending → Acknowledged` before inline return; parent reaches `WorkState.ResultAvailable` with zero wake run and zero duplicate re-delivery after restart. Losing race to cohort claim returns result without mutating claim. |
| **Crash During `mode: "wait"`** | Kill runtime while parent waits on `SettledOnly` child (and child finishes before or after restart) | Startup Step 1b upgrades all undelivered `SettledOnly` tasks to `Always` before lanes open; parent cohort receives result exactly once—zero stranded results. |
| **Depth-3 Cancel Middle Thread (B5)** | Root spawns Middle → Middle spawns Leaf → cancel Middle while Leaf is active / pending | Stop TX moves Middle's `Pending`/`Claimed` leaf tasks to `Disposed` (and late-settling Leaf goes straight to `Disposed`); Middle transitions to `WorkState.ResultAvailable` and Root receives a terminal result instead of waiting forever. |
| **Usage-Limit Parked Child Under `wait` & `async` (B6)** | Child hits `UsageLimitHint` under BOTH `mode: "wait"` and `mode: "async"` (plus crash while 30 children parked) | `work_state` stays `WorkState.Working` while `usage_limit_resume_at IS NOT NULL`; child is NEVER reported finished early; `DispatchDueUsageLimit` transitions smoothly to linked continuation run; restart re-arms `DueHintScheduler` without burning continuation budget. |
| **Reuse Thread After Cancel (B7)** | Cancel a delegated child (and a root thread), then reuse child via `reuse_child_thread_id` (and send new `SubmitMessage` on root) while a delayed `DelegatedTasksStop` runs | Accepted new work clears `stop_requested = 0` (when no ancestor stop is active) and bumps `stop_epoch`; reused thread can delegate, recover from crashes, and resume usage limits; stale `DelegatedTasksStop` ignores runs with `created_at_stop_epoch > target_stop_epoch`. |
| **Control & Provider-Quota Starvation (B8)** | (1) Queue 100 `other` control rows ahead of 1 `ProviderTurnInterrupt`; (2) queue 100 `Turns` rows for a rate-limited provider ahead of 1 healthy-provider row | `idx_effect_runnable_heads_claim` claims `admission_class = 'interrupt'` immediately via reserve, and keyset-paged quota filtering (<= 16 pages x 32 rows) claims the healthy provider immediately with zero starvation. |
| **Shutdown With 30 Idle ACP Sessions (B9)** | Open 30 idle ACP sessions + 1 active session with mismatched `interrupt_turn`, then trigger `rt.shutdown(grace_ms)` (verified in `b2-proto/`) | `AcpPrioritySlot.close` beats `interrupt_turn`, mismatched `turn_id` is ignored, idle actors wake via 20 ms `recv_timeout` + `Sink.close`, and Scope 2 joins all 30 sessions cleanly with zero hang. |
| **Outbox Process-Loss Split & Exhaustion** | Crash with all 18 `EffectKind`s in `pending` and `running`; exhaust `CheckpointCapture` and `ProviderTurnStart` retries | Exact 7 `PROCESS_BOUND` (`pending` + `running`) → `cancelled`; exact 11 `REPLAY_SAFE` (`running`) → `pending`; `failed` rows untouched. Exhausted `CheckpointCapture` clears `awaiting_checkpoint_capture = 0`; exhausted `ProviderTurnStart` runs `failStartingRun`. |
| **Stop Parent While Child Is Spawning** | Parent calls `task_cancel` / `InterruptRun` concurrently with child calling `delegate_task` | Cascade TX sets durable `threads.stop_requested = 1` on descendants; under-lock ancestor gate rejects grandchild spawn; rescanning `DelegatedTasksStop` guarantees zero escaping grandchildren. |
| **50,000 Pending Effects With Blocked Head (S6-8)** | Enqueue 50,000 pending effects across 1,000 threads (`<= 50` unsettled/thread; `MAX_UNSETTLED_EFFECTS_PER_THREAD = 256`) behind blocked heads plus 10 runnable threads | `effect_runnable_heads` non-partial index trims in O(log N) per class, per-thread head recompute stays O(U_thread) (`<= 256`), serving runnable threads immediately without approaching `bsqlite`'s `MAX_INDEX_IDS`. |
| **Shutdown With Full `StoreWriter` Channel** | Fill `StoreWriter`'s `Channel<WriteReq>` and invoke `rt.shutdown(grace_ms)` natively (`PoolTasks`) | Nested Scopes 0–3 cancel only Scope 3, close channels inside-out, drain all pending final commits and `wal_checkpoint(TRUNCATE)` without `ChannelClosed` or deadlock. |
| **Ambiguous `COMMIT` (Durable Despite Error, S6-1)** | Inject I/O error on `COMMIT` for `CommitCommand`, `ClaimEffects`, and `SettleEffect` after WAL frame became durable (native file-backed suite) | `StoreWriter` stops publishing, closes & reopens RW handle, executes per-variant durable re-read (`command_receipts`, `idx_effect_outbox_claim_token`, `effect_outbox.status`), never strands `running` effects, and wakes lanes without duplicating or losing publish. |
| **Depth-3 Async Delegation Chain** | Root spawns Child A (`async`) → Child A spawns Grandchild B (`async`) → Child A's turn finishes while B still runs | Child A stays `WorkState.WaitingForChildren` until B reaches `ResultAvailable` and A completes its cohort wake; Root never receives an early partial result. |
| **`mode: "wait"` Timeout / Cancel Race** | Child finishes 1 ms before or after wait timeout | Uninterruptible `defer` upgrades `completion_wake = Always`; parent receives result exactly once (no duplicate wake, no stranded result). |
| **Context Handoff Crash** | Crash between `context_handoffs.status = 'injected'` and `PromptAccepted` | Recovery transitions handoff `injected → restored` by `HandoffId` and re-injects on next attempt. |
| **Stop vs Late Provider Completion** | `InterruptRun` races `TurnCompleted` on same `attempt_id` | CAS `writeIfRunCurrent` + unpaired `InterruptRequest` suppresses `Completed`, finalizes `Interrupted`, cancels queued steers. |
| **Event Pruning vs Stale Subscriber** | Prune events through seq 500; reconnect client at seq 100 | `event_log_pruned_through = 500` persisted before delete; subscriber forced to full bounded snapshot resync. |

### 10.4 Concurrency Fuzzing, Rebuild-Compare, Wire Strictness, SQL & Allocation Budgets

1. **30-Way Parallel Fan-Out `--seeds 64` VM Test:** Root coordinator spawns 30 parallel subagents (within default `32/parent`, `64/root` caps, paced by `DelegateLaunchAdmission`; mix of `async`, `wait`, nested depth 3, escalated `UserQuestion`s answered via `pending_request`, mid-flight `task_cancel`, and `InterruptRun`) under `blood test --engine vm --seeds 64`, asserting zero lock-rank violations, zero linear handle leaks, batched cohort delivery counts, and **`work_state == WorkState.ResultAvailable`** at quiescence for every thread that executed work runs (P2-21; only threads with zero runs remain `Idle`).
2. **Rebuild-and-Compare Projection Invariant Test (Appendix A #1, P2-8):** After every fuzz/recovery run, reconstruct `threads.work_state`, `threads.latest_turn_ordinal`, `effect_runnable_heads`, and `thread_search_docs`/`thread_search_fts` from raw authoritative tables and assert 100% equality plus `PRAGMA integrity_check` and zero FK violations (including verifying FK-safe `PurgeDeletedThread` and `PruneSettledOutbox` order, S6-12).
3. **Exhaustive Policy & Wire-Strictness Tests:**
   - **Transition Policy Table Test (P1-1, B3):** Exhaustive matrix over `(target_available × live_session_exists × same_driver × same_continuation_key × same_instance × same_model × same_runtime_mode × same_workspace × has_strong_native_ref × caps)` verifying max-severity composition, zero masked privilege reductions, **and explicit B3 rows**: (a) weak ref + daemon restart (`live_session_exists = false, has_strong_native_ref = false`) + model/mode/workspace change → `CreateWithHandoff` (never `Reject`), (b) live session + weak ref + `RestartAndResume` mode/model/workspace support → `CreateWithHandoff`, and (c) `SelectionTransitionSupport.Unsupported` → `Reject`.
   - **Recursive `deny_unknown_fields` Suite (P2-18):** One unit test per struct/enum reachable from `Command`, `AgentCommand`, and MCP tool arguments verifying unknown keys fail decoding.
   - **Schema Keyword & Secret Redaction Tests (P2-20, P1-23, P1-24, S6-6):** Verify unsupported Draft 2020-12 keywords (`pattern`, `format`, `if`/`then`/`else`) fail at creation time; verify secrets split across 2-byte streaming chunks, base64 at all 3 byte alignments (offsets 0, 1, 2 for `>= 9`-byte secrets), URL-encoded forms, and `args_json`/`summary_json`/`payload_json` never appear in DB/WAL/`CommandOutputHub`.
4. **SQL Statement-Count & Byte-Transfer Budgets (S6-8, S6-11):** Instrumented `StoreWriter` / `StoreReaderPool` asserts:
   - Single command commit: `<= 12` SQL statements.
   - `ProviderCommitBatch` of 64 streaming deltas: `1` transaction, O(chunk) `turn_item_chunks` inserts; 64 deltas across `<= 4` active runs coalesce before SQL into `<= 4` units (`<= 12` statements including rolling `SAVEPOINT batch_unit` / `RELEASE batch_unit`), and worst-case 64 distinct non-coalescable units stay `<= 3` statements per unit inside `1` transaction (S6-11).
   - Claiming from 50,000 pending effects (across `1,000` threads, `<= 50`/thread; single-thread cap `MAX_UNSETTLED_EFFECTS_PER_THREAD = 256`): O(log N) via `effect_runnable_heads` (`<= 2` statements per claimed effect when unblocked; `<= 16` keyset pages under active `QuotaFilter`).
   - Cold bounded thread open: `<= 6` queries and `<= 512 KiB` wire snapshot bytes.
5. **`INDEXED BY` & Query Plan Verification:** Run every `INDEXED BY` query directly on `bsqlite` (which raises a hard error on missing index or unimplied partial predicate) AND verify non-partial trimmed `ORDER BY ... LIMIT` plans (optional CI parity check via system `sqlite3` `EXPLAIN QUERY PLAN` asserting zero unintended `SCAN`).
6. **`@budget(max_heap_allocs: 0)` Hot-Path Tests:** Annotate `can_bypass`, `decide_provider_session_transition`, `last_queue_position`, `steer_queue_position`, `move_queued_run_position`, `runtime_mode_rank`, `schedule.Driver.step`, and `StreamRedactor` no-match fast path with `@budget(max_heap_allocs: 0)`.
7. **Soak Tests:** 10,000-turn simulated soak (VM + native file-backed WAL soak) verifying WAL frames stay strictly below `65_536` (under `bsqlite`'s `262_144` cap), `CommandOutputHub` stays bounded at `64 KiB/call`, `LiveStreamBudget` never exceeds `8 MiB/subscriber`, and `event_log_pruned_through` advances smoothly.

---

## 11. Zonda Subagents Integration Blueprint & Phased Delivery Plan

### 11.1 Layer Placement & Canonical Ownership (`docs/adr/0001`, `docs/invariants.md`)

```
L0  zonda.time
L1  zonda.doc
L2  zonda.engine
L3  render, media, zonda.snapshots
L4  zonda.proto, zonda.plugins, zonda.redact, zonda.secrets
L4b orch.core, orch.mcp (+ vendored Blood mcp/jsonrpc), orch.store, orch.runtime, orch.extensions  <-- ZERO zonda.* deps
L5  zonda.acp (stays pure; zero orch.* / zero zonda.engine), zondad (wires apps/zondad/orch/*)
L6  zonda_ui (ONLY talks to zondad over daemon RPC; NEVER imports zonda.engine or orch.store)
```

**Canonical Ownership Preserved:**
- `orch.*` owns thread/run/task/outbox/cohort state machines and `orch.db` (`bsqlite`).
- `zonda.acp` remains the sole canonical ACP protocol wire client (extended only with protocol-generic capabilities: inbound `fs/read_text_file`, `elicitation`, `usage_update`, `plan`, optional stdio MCP transport; never importing `orch.*` or `zonda.engine`).
- `apps/zondad/orch/` is the thin Zonda host composition root that:
  1. Generates `std.crypto.SipKey.random()` (`std.sys.Random`) and injects it into `orch.store`.
  2. Composes `ProviderMux` (wiring `ZondaAcpProviderAdapter` alongside any additional providers), `IsolationMux` (`Shared` + `Host { name: "zonda_workspace_lock" }`), `CheckpointMux` (`Host { name: "zonda_snapshot" }` wrapping `pkg/snapshots`), `HostTools` (exposing Zonda timeline/media/secret tools through `orch.mcp`'s `tool_search`/`tool_call`), and `ConfinedFs` (descriptor-relative path confinement for ACP file callbacks).
  3. Maps Zonda's `Gate.check`, `Caller`, and `Seat` into server-verified `AuthContext` (`Principal.Human` for UI RPC, `Principal.Agent` for MCP seats).

### 11.2 Upgrading `apps/zondad/chats/keeper.blood`

Today `apps/zondad/chats/keeper.blood` owns a single flat in-memory chat session per project with ephemeral turn state. Integration replaces/upgrades `keeper.blood` in stages:
1. Back each Zonda chat thread with an `orch.db` inside the project's local state dir (`.zonda/orch.db`, WAL mode, `wal_autocheckpoint = 0`, host-injected `std.crypto.SipKey.random()`).
2. Wrap `zonda.acp.AcpSession` inside `ZondaAcpProviderAdapter` (single-owner actor with priority `Interrupt`/`Close` slot and 20 ms `AcpSession.next_item_within` slices per §7.3), keeping `keeper.blood` as the facade for existing `zonda_ui` chat RPCs while delegating turn execution, interrupts, steers, and recovery to `OrchestratorRuntime`.
3. Stream `LiveStreamHub` (`StreamFrame.Handshake` with `offset_encoding: Utf8Bytes`) thread updates and `CommandOutputHub` terminal rings out through `zondad`'s existing UI notification transport so `zonda_ui` renders live subagent trees, `workState` badges, held recovery runs, and human-only approval cards without ever touching `zonda.engine`.

### 11.3 Avoiding the `Edits` Queue Deadlock (`ToolHome.Orchestrator`)

In `apps/zondad/mcp/routes.blood`, `.Turn` tools are serialized through the per-project `Edits` queue (1 active job per project). If `delegate_task(mode: "wait")` or `task_status` ran inside `.Turn`, a coordinator waiting for a child subagent that calls an edit tool would **deadlock** (`parent holds Edits → child waits for Edits`).

**Fix (Canonical Pattern from `apps/zondad/mcp/code_mode.blood`):**
- Introduce `ToolHome.Orchestrator` (off-queue, analogous to `ToolHome.CodeMode`) for all 6 core orchestration tools (`delegate_task`, `task_status`, `task_cancel`, `pending_request`, `orchestrator_capabilities`, `submit_output`) plus `tool_search`/`tool_call`.
- Orchestration handlers **never** hold the `Edits` mutex while awaiting child runs or DB/provider I/O. Only concrete document-mutating tools (`EditTimeline`, `ApplyProposal`, etc.) enter the `Edits` queue.

### 11.4 Closing the `AcpSession` `supports_mcp_http` Gap (`AcpMcpStdioBridge`)

`pkg/acp/client.blood` (`session_new`, L502–508, check at L505) currently omits `.Http` MCP servers when an ACP agent does not advertise `mcpCapabilities.http`, and `apps/zondad/chats/keeper.blood` (`ChatDesk.open_session`, revoke at L158) revokes the `Seat` token in that case—leaving stdio-only ACP agents unable to call Zonda or orchestration tools.

**Fix:**
1. Ship a tiny built-in stdio bridge subcommand (`zondad --mcp-stdio-bridge` or standalone `zonda-mcp-bridge`) speaking MCP JSON-RPC 2.0 over stdin/stdout and forwarding authenticated requests to `zondad`'s local loopback/Unix-socket MCP endpoint.
2. Pass the run-bound dual-clock session bearer token (§9.2) strictly via `ZONDA_MCP_SESSION_TOKEN` env var (never argv).
3. In `ZondaAcpProviderAdapter.open_session`: if the ACP agent advertises `mcpCapabilities.http`, register the direct `.Http` MCP server; otherwise register the `.Stdio` `AcpMcpStdioBridge` entry. Both paths share identical `Seat` / `Caller` / `AuthContext` / `Gate.check` authorization and revocation lifecycles.

### 11.5 Preserving `Gate.check`, `Caller` Pinning & Creative-Studio Subagent Roles (AppA-4)

Zonda edits a single creative-studio project document (`zonda.json` + timeline + media assets) rather than a Git repo with arbitrary parallel worktrees. Per Appendix A #4, M4 uses **`Edits` serialization plus base-revision staged proposals** (no CRDT):

**Creative-Studio `WorkerRole` & `Caller` Integration (`apps/zondad/mcp/caller.blood`):**
Extend `Seat` and `Caller` (retaining existing `Gate.check` + canonical project-root pinning) with a strictly narrowing `WorkerRole` and `IsolationKind.Host { name: "zonda_workspace_lock" }`:

| `WorkerRole` | `ExecutionModes` Mapping | Allowed Zonda Tools (`sort_tool` + `Gate.check`) | Concurrency with Siblings |
|---|---|---|---|
| `ReadOnlyQa` | `InteractionMode.Plan` + `RuntimeMode.ApprovalRequired` | Read-only project inspection, transcript/scene search, frame/waveform inspection, QA checks, `submit_output`. **Zero** `Edits` mutations. | **Full parallel** (up to 30 concurrent QA/caption/review subagents). |
| `MediaJob` | `InteractionMode.Default` (narrowed to `.Job` tools only) | Off-document media pipelines (transcribe, render preview, asset import/probe into staged media cache) + `submit_output`. | **Full parallel** (runs on `.Job` workers, never mutates `zonda.json` directly). |
| `Writer { scope }` | `InteractionMode.Default` + inherited `RuntimeMode` ceiling | Direct document mutations serialized via `Edits` queue, OR staged `proto::Transaction` proposals carrying an explicit `base_revision: u64` (refused with `ToolFailureCode.Conflict` if `current_doc_revision != base_revision` when the coordinator applies them). | **Serialized** through `Edits` queue (or parallel proposal generation with optimistic `base_revision` check on apply; zero CRDT). |

**`TurnChanges` & `pkg/snapshots` Coordination (`CheckpointProviderKind.Host { name: "zonda_snapshot" }`):**
- `ZondaSnapshotCheckpointProvider` binds each `Writer` run's pre-turn baseline and post-turn snapshot in `pkg/snapshots` (`history.db`, `MAX_SNAPSHOTS = 1024`).
- Add a `pinned` flag (or named pin set) to `pkg/snapshots` so active checkpoint baselines referenced by `checkpoints.pinned = 1` are **never** evicted by the 1,024-snapshot LRU retention pass; unpin on thread settle/delete/prune.
- `isCheckpointRestoreIsolated` verifies no other active `Writer` run is executing on the same `project_id` before restoring a snapshot (concurrent `ReadOnlyQa` subagents are interrupted or notified of the snapshot generation bump).

### 11.6 Phased Vertical Delivery Plan

Each milestone is a self-contained vertical slice passing `tools/heavy tools/blood test` with zero dead code:

| Phase | Packages / Scope | Deliverable & Verification Gate |
|---|---|---|
| **M1: Core + `bsqlite` Store** | `pkg/orch_core`, `pkg/orch_store` | Validated transparent IDs (`impl std.SipHash`), `std.FieldPatch<T>`, `AuthContext`, `Command`/`AgentCommand` (recursive `deny_unknown_fields`), `QueuedRunOrder` (+ `move_queued_run_position`), severity-combining `decide_provider_session_transition`, fail-closed JSON Schema subset validator, v1 `bsqlite` DDL (0 triggers, 0 expr indexes, `thread_search_docs` + FTS5 without `UNINDEXED`, `effect_runnable_heads`, `turn_item_chunks`, real FKs), `WriteReq` single-writer atomic commit, ambiguous-`COMMIT` recovery, `INDEXED BY` & rebuild-compare + file-backed WAL tests. |
| **M2: Runtime Engine + Replay + Native Suites** | `pkg/orch_runtime` | Nested Scopes 0–3 + inside-out shutdown, repeatable cap-1 wake `Channel<()>`, `race` per-effect cancel, Lock hierarchy, 4-lane Effect Outbox (`soft_slots`/`hard_in_flight_cap`/`soft_slot_release_after`, 18-effect atomic terminal settlement, `reconcileAfterProcessLoss` cancelling `pending`+`running`), `DelegateLaunchAdmission`, `ProviderMux`, `schedule` retries + `RetryBudget`, `ProviderCommitBatch`, `CommandOutputHub`, `LiveStreamBudget` (`StreamFrame.Handshake`), `DueHintScheduler` (+ clock-setback clamp), `ReplayFakeAdapter` VM `--seeds` suite + mandatory native `PoolTasks` cancellation/drain & file-backed WAL suites. |
| **M3: Subagent Protocol + MCP Surface** | `pkg/orch_mcp` (+ vendored `mcp`/`jsonrpc`), `pkg/orch_runtime` | `CoreToolId` (`delegate_task`, `task_status`, `task_cancel`, `pending_request`, `orchestrator_capabilities`, `submit_output`, `tool_search`, `tool_call`) + `HostTools` port, `mode: "wait"` uninterruptible + startup crash upgrade, batched cohort delivery (+ `Claimed → Pending` recovery), `workState` depth-3 nested completion, `UserQuestion`-only escalation + human-only approvals, stop-safe ancestor cascade, `SecretDeliveryChannel` + `StreamRedactor`, 30-way parallel fan-out VM test. |
| **M4: Zonda ACP & Daemon Integration** | `apps/zondad/orch`, `pkg/acp` (minimal wire gaps), `pkg/snapshots` (pinning) | `ZondaAcpProviderAdapter` (single-owner actor + priority interrupt/close slot + 20 ms `next_item_within` slices), `AcpMcpStdioBridge`, `ConfinedFs` descriptor-relative containment, `ToolHome.Orchestrator` off-queue routing, `WorkerRole` (`ReadOnlyQa` / `MediaJob` / `Writer` with `Edits` + `base_revision` staged proposals), `ZondaSnapshotCheckpointProvider`, live `zonda-mock-acp` acceptance tests. |
| **M5: Extensions & UI Surface** | `pkg/orch_extensions` (pure-Blood `std.sys.Process` Git CLI, zero C FFI), `apps/zonda_ui` | Git `WorktreeIsolation` / `GitCheckpoint`, idle compaction + two-phase context handoff, optional `Workflows` activity journal, `CronSchedule` wall triggers, `zonda_ui` subagent drawer + `tools/desk` screenshot verification. |

---

## Appendix A: Architectural Decisions (Round 1 Review Verdicts)

All five architectural trade-offs raised in Round 1 have been resolved and integrated throughout Sections 2–11:

1. **Zero SQLite Triggers vs Explicit Maintenance in Single-Writer TX — ACCEPTED:** Zero triggers remain in Migration v1 (preserving full `ALTER TABLE` support in `bsqlite`). All projection writes (`threads.work_state`, `latest_turn_ordinal`, `effect_runnable_heads`, `thread_search_docs`/`thread_search_fts`) are consolidated into one module (`orch.store.projections`) inside `StoreWriter`, P0-1 (`thread_search_docs` + FTS5 without `UNINDEXED`) is fixed before M1, and a mandatory **rebuild-and-compare** invariant test (§10.4) verifies zero drift.
2. **UTF-8 Byte Offsets vs Legacy UTF-16 Delta Offsets — ACCEPTED:** Native Blood streaming uses UTF-8 byte offsets aligned on `str.floor_char_boundary`, explicitly negotiated via `StreamFrame.Handshake { offset_encoding: OffsetEncoding.Utf8Bytes }` (§5.6). Translation to UTF-16 code units happens exclusively in an optional wire-edge bridge if a legacy JS/Electron client ever connects.
3. **`orch.runtime` Transitive Capability Surface (`StorePort`) — REJECTED `StorePort`:** `orch.runtime` depends directly on `orch.store` (§2.1, §2.2). Inverting storage behind a `StorePort` would duplicate every store DTO merely to trim a manifest line while Blood layers already virtualize `Fs`, `Clock`, `Random`, and `Tasks`. If an injection seam is ever needed later, it will be a narrow `StoreWriter` handle service rather than a mirrored repository trait.
4. **Writer Subagent Concurrency in Zonda — ACCEPTED for M4:** Direct `Writer` mutations serialize through Zonda's `Edits` queue; parallel editing uses staged `proto::Transaction` proposals carrying an explicit `base_revision: u64` that are refused (`Conflict`) when stale (§11.5). No CRDT in M4.
5. **Single-Owner Actor for Linear `AcpSession` — ACCEPTED WITH CHANGES (B2, B9):** Session actors are owned inside a Scope 2 `SessionSupervisor` task receiving `SpawnSession { req, reply }` and transferring linear per-session state over a scope-lived `ActorStart` handoff channel (B2). Each actor maintains single ownership of linear `AcpSession`, uses an out-of-band `AcpPrioritySlot { close: bool, interrupt_turn: Option<ProviderTurnId> }` where `close` always beats `interrupt_turn` and mismatched `turn_id`s are ignored (B9), wakes idle sessions via 20 ms `recv_timeout` slices + `Sink.close`, polls active turns in 20 ms slices via `AcpSession.next_item_within` (never `next_event_within`, P2-14), and integrates cancellation via nested scopes + typed `EffectRace` (compiler-verified in `b2-proto/`).

---

## Appendix B: Critique Round 1 Resolution Log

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
