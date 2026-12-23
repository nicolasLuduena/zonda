# Comparison harness

Gives the Rust and the Blood version of Zonda the same work and reports every difference. A porting
ticket is done when its operations are marked as ported here and the harness passes. The decisions
are in [ADR 0004](../docs/adr/0004-comparison-harness.md).

## Run it

```
blood/harness/run                 # everything: builds both sides, then compares
blood/harness/run --op time.checked_add --cases 1000000 --seed 7
blood/harness/run --op time.checked_add --args '{"a":1,"b":2}'
blood/harness/run --case div-by-zero
blood/harness/run --scenario cli
blood/harness/run --selftest      # damages one side on purpose and checks that it is noticed
blood/harness/run mutants         # plants the bugs of mutants/ in a copy of the Blood side
```

Exit code 0 means equal, 1 a difference (or a crash or hang on either side), and 2 that nothing was
compared: a build failed, no case matched, or the harness itself is broken. A mismatch shows the
case, both outputs, the first difference and the command that replays it. The seed is always
printed; the default seed is 1, so two plain runs do the same work.

Builds and work files go to `$ZONDA_HARNESS_SCRATCH` (default
`~/.cache/zonda/harness`). Two runs at once need two such folders. Every
`zonda` runs with its own home, config, runtime and project folders below it, and the harness stops
the daemons it started.

## What is compared

| | Where | How |
|---|---|---|
| Functions, commands and JSON | `cases/*.jsonl` and generated cases | one JSON request to each side, one answer back |
| Files, the CLI, exports | `scenarios/*.json` | the same steps in two folders; after each step the answers and all files are compared |

A `reopen` step copies the project of each side and lets each side continue with both copies, so
Rust also opens what Blood wrote and the other way round.

An operation or scenario with `ported: false` runs **Rust against Rust**. That tests the harness and
shows that the Rust answer is repeatable; it says nothing about Blood. The summary says which is
which.

## Add an operation

For `doc.parse_color`, say:

1. `oracle/src/ops.rs`: a row in `OPS`, `("doc.parse_color", |a| answer(Color::parse(text(a, "text")?)))`.
2. `../pkg/subject/ops.blood`: an arm in `run` with the same name, that returns the same JSON or fails with
   `Fail.Domain { kind, message }`. `kind` is the path of Rust variant names, such as
   `Doc.Time.Overflow`.
3. `../pkg/compare/ops.blood`: a row in `ops`, `Op { name: "doc.parse_color", ported: true, share: 10 }`, and an
   arm in `generate` that returns the arguments as JSON. `share: 0` means committed cases only.
4. Optional: named cases in `cases/doc.jsonl`, one `{"name":..,"op":..,"args":{..}}` a line.

Weight a generator towards the values where the code changes its mind, and read the summary line: it
counts the successes and every error kind, so a kind that never appears was never tested.

To port one that is already listed, do step 2 and set `ported: true`. The harness fails when the Blood
side answers an operation that isn't marked. A scenario that is ported also needs the path of the
Blood `zonda` in `settings` of `../pkg/compare/main.blood`.

## Normalisations

Everything is compared exactly, except for the following. The first three apply only to answers that
are not already equal, and the summary counts how often each was needed.

| Name | What is ignored | Why | Where |
|---|---|---|---|
| root path | a side's own work folder becomes `$ROOT` | the sides work in different folders | `../pkg/compare/normalise.blood` |
| foreign text | the wording of an error from serde_json, SQLite or the OS; its class (`json Eof`, `io NotFound`) must match | Blood has other libraries | `../pkg/compare/normalise.blood` |
| compressed_bytes | the number after this key in an answer | depends on the compressor | `../pkg/compare/normalise.blood` |
| sqlite | page layout and row order; schema, pragmas, journal format and every row must match | the same database can have many byte forms | `oracle/src/files.rs` |
| gzip | the compressed bytes of a snapshot; the unpacked text must match and the stored size must be true | as above | `oracle/src/files.rs` |
| png | the compressed `IDAT` data; the pixels and every other chunk must match | as above | `oracle/src/files.rs` |

Not looked at: file times, owners, and the `runtime` folder (PID, port and token of the daemon). JSON
files, their key order and their last newline are compared as bytes.

Timestamps are not ignored. Engine operations take the time as an argument, and `clock.c` is preloaded
into every `zonda` so that both sides read the same clock. Snapshot ids count up, so they match too.

## Known gaps

- Blood programs may not go through libc for the time. If a Blood `zonda` ignores `clock.c`, its
  timestamps differ and the scenario fails; it then needs its own way to read
  `$ZONDA_HARNESS_CLOCK`.
- A message of Zonda's own that travels inside a serde error counts as foreign text, so its wording
  is not compared. Give such a check its own operation.
- The command line has no error classes: a Blood `zonda` that prints a library's error with other
  words is reported as different.
- Exports render on the GPU of this machine. Another GPU, or none, may give other pixels, but both
  sides then run on the same one.
- Only PNG export is covered: no JPG, WebP, PDF, video, fonts or text layers.
