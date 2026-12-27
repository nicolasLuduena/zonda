# `pkg/engine`

Deterministic in-memory command bus, atomic transactions, undo/redo history, and diff replay (`zonda.engine`).

## First-check commands

Run from `pkg/` so Blood loads only the pure workspace:

```sh
cd pkg
../tools/heavy ../tools/blood check engine
../tools/heavy ../tools/blood lint engine
../tools/heavy ../tools/blood test engine
```

Tight inner loop on a single test:

```sh
cd pkg && ../tools/heavy ../tools/blood test -k 'name' engine/replay_tests.blood
```

## Boundaries & invariants

- **Pure `caps: []` core** (`pkg/engine/package.blood`): depends strictly on `zonda.doc`, `zonda.proto`, and `zonda.time` with `caps: []`. Core command execution, validation, history derivation, and diff replay must stay pure—no filesystem, network, clock, daemon, or UI calls. Disk persistence lives only at the `ProjectStore` edge (`pkg/engine/store.blood`) with explicit `needs { std.sys.Fs }`.
- **Exact `zonda.time` ticks**: represent every timed edit, clip span, trim, split, and keyframe timestamp with exact integer/rational `zonda.time.Ticks` / `Rational` (`pkg/time/ticks.blood`, `pkg/time/rational.blood`). Never introduce floating-point time coordinates or durations.
- **Atomic transactions**: every project mutation enters through `CommandBus.commit` (`pkg/engine/bus.blood`) and `apply_command` (`pkg/engine/apply.blood`). Validate inputs up front and apply all commands in a `Transaction` atomically—a failure in any command leaves `Project`, `copy_docs`, `transcript_docs`, and `revision` unchanged.
- **Deterministic replay & lossless undo/redo**: every forward `DiffOp` emitted by `apply_command` must have an exact inverse derived in `pkg/engine/history.blood` (`HistoryEntry`, `derive_inverse_op`) and replay identically through `apply_diff_op` (`pkg/engine/replay.blood`). Adding a new `Command` or `DiffOp` requires updating `apply.blood`, `history.blood`, and the corresponding `replay_*.blood` module together with round-trip undo/redo tests.

## Performance & `@budget`

- Annotate zero-allocation hot paths (tight lookup, validation, and replay helpers) with `@budget(max_heap_allocs: 0)` and verify with `../tools/blood test`.
- Measure before optimizing using `../tools/blood profile` (`--lines`, `--alloc`, `--heap-live`) rather than guessing allocation sites.
