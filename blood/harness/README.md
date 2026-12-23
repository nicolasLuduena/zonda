# Comparison harness

Gives the Rust and the Blood version of Zonda the same work and reports every difference. A porting
ticket is done when its operations are marked as ported here and the harness passes. The decisions
are in [ADR 0004](../docs/adr/0004-comparison-harness.md).

## Run it

```
blood/harness/run                 # everything: builds both sides, then compares
blood/harness/run --op time.checked_add --cases 1000000 --seed 7
blood/harness/run --cases 100000  # that many for every operation that generates cases
blood/harness/run --op time.checked_add --args '{"a":1,"b":2}'
blood/harness/run --case div-by-zero
blood/harness/run --scenario cli
blood/harness/run --selftest      # damages one side on purpose and checks that it is noticed
blood/harness/run mutants         # plants the bugs of mutants/ in a copy of the Blood side; the
                                  # generated cases of a default run have to catch each one
```

Exit code 0 means equal, 1 a difference (or a crash or hang on either side), and 2 that nothing was
compared: a build failed, no case matched, or the harness itself is broken. A mismatch shows the
case, both outputs, the first difference and the command that replays it. The seed is always
printed; the default seed is 1, so two plain runs do the same work. A side that crashes or hangs six
times is not asked further; the summary then says `cases NOT ASKED` and the run fails.

The driver numbers its requests and never uses a number twice for one program. An answer with another
number is a difference, and so is anything a program says without being asked, up to its end.

Builds and work files go to `$ZONDA_HARNESS_SCRATCH` (default
`~/.cache/zonda/harness`). Two runs at once need two such folders. Every
`zonda` runs with its own home, config, runtime and project folders below it, and the harness stops
the daemons it started.

`--selftest` runs the driver once for each kind of damage, with programs, cases and scenarios of
`selftest/` in place of the real ones. To see what an older driver misses, name it in `$ZH_DRIVER`.

## What is compared

| | Where | How |
|---|---|---|
| Functions, commands and JSON | `cases/*.jsonl` and generated cases | one JSON request to each side, one answer back |
| Files, the CLI, exports | `scenarios/*.json` | the same steps in two folders; after each step the answers and all files are compared |

In a scenario both sides must also give the exit code or the error kind that the step expects.

A `reopen` step copies the project of each side and lets each side continue with both copies, so
Rust also opens what Blood wrote and the other way round. The original folders must stay as they were.

An operation or scenario with `ported: false` runs **Rust against Rust**. That tests the harness and
shows that the Rust answer is repeatable; it says nothing about Blood. The summary says which is
which.

## Add an operation

Each crate has one file per side, so two tickets that port different crates don't meet. For
`doc.parse_color`, say:

1. `oracle/src/ops/doc.rs`: a row in `OPS`, `("doc.parse_color", |a| answer(Color::parse(text(a, "text")?)))`.
2. `../pkg/subject/ops_doc.blood`: an arm in `run_doc` with the same name, that returns the same JSON or
   fails with `Fail.Domain(Problem { kind, message })`. `kind` is the path of Rust variant names, such
   as `Doc.Time.Overflow`.
3. `../pkg/compare/ops_doc.blood`: a row in `doc_ops`, `Op { name: "doc.parse_color", ported: true, cases: 5000 }`,
   and an arm in `generate_doc` that returns the arguments as JSON. Leave `cases` out for committed
   cases only; otherwise it is at least 100.
4. Optional: named cases in `cases/doc.jsonl`, one `{"name":..,"op":..,"args":{..}}` a line. A generator
   that needs a large document finds every `cases/*.json` in `samples`, by file name.
   For input that Rust refuses and Blood accepts on purpose, see "Known gaps of the port" below.
5. For each rule that is easy to get almost right, a patch in `mutants/`. The generated cases have to
   catch it.

A package that the Blood side uses for the first time also needs a line in
`../pkg/subject/package.blood`. A new crate needs its three files and a line in `ops/mod.rs` and in
both `ops.blood`; `doc`, `engine` (also `bus.*` and `store.*`), `proto` and `time` are there.

`cases` is the operation's own number, whatever the others do. A plain run should stay under about
20 seconds: 10,000 cases of a simple function take less than a tenth of a second, 10,000 of `bus.run`
about five seconds.

Weight a generator towards the values where the code changes its mind, and read the summary line: it
counts the successes and every error kind, so a kind that never appears was never tested. The run
fails when less than 10% of the generated cases succeed (of their steps, for an operation with steps);
committed cases don't count here. `least_ok` sets another percentage for an operation that has to fail
more often.

For code that rounds, look at `aimed` in `numbers.blood`: it solves for the operands that leave a chosen
remainder, which random ones hardly ever do.

- **Several steps in one operation**: answer `{"steps":[{"ok":..} or {"err":{..}}, ..], ..}`. The summary
  then counts the steps and their error kinds too. No other answer may start with `{"steps":[`.
- **An error of a library or the system** inside one of Zonda's: set `foreign` to its class and its
  text, and end the message with that text. The classes are `json Eof`, `json Syntax`, `json Data`,
  `json Io`; `utf8 at N`, with the number of valid bytes before the first bad one; `io ` and Rust's
  `ErrorKind`, as in `io NotFound`; and `sqlite N`, with SQLite's extended result code (or `sqlite ` and
  the variant of `rusqlite::Error` where SQLite itself reported nothing).
- **Untrusted bytes**: take `text`, or `hex` for bytes that aren't UTF-8 (`bytes` in `ops/mod.rs`).

To port one that is already listed, do step 2 and set `ported: true`. The harness fails when the Blood
side answers an operation that isn't marked. A scenario that is ported runs its `op` steps in Blood;
one that also uses the command line needs the path of the Blood `zonda` in `settings` of
`../pkg/compare/main.blood`, and is refused without it.

### Known gaps of the port

Where Blood accepts input that Rust refuses, and is meant to, a committed case says so and why:

```
{"name":"bad-transcript","op":"doc.project","args":{..},"gap":{"kind":"InvalidField","says":"transcripts","why":"transcripts stay raw text"}}
```

It passes only while Rust answers exactly this error kind with a message containing `says` and Blood answers
`ok`; what is inside that `ok` is not compared. An empty `says` or `why` stops the run. When the two agree
again, it fails until the mark is removed. Generated cases can't have gaps, so keep a generator away from such
input. The summary counts the gaps of each operation, and `--case NAME` prints the reason.

## Normalisations

Everything is compared exactly, except for the following. The summary counts how often each of the first
three was needed. Both answers must also have the right form and be JSON to the last byte.

What may differ is cut out of the text and leaves a hole with the name of the rule, `⟦root path⟧`. A side
can't print a hole: where it uses the mark `⟦` itself, the mark is doubled. For the same reason every line
that a command prints stands behind a bar in a report, and in the list of files the words of the harness
are keys of an object, never a text or a file name.

| Name | What is ignored | Why | Where |
|---|---|---|---|
| root path | a side's own work folder is ignored, in answers and files | the sides work in different folders | `../pkg/compare/normalise.blood` |
| foreign text | in an error object with `foreign`: that text, there and at the end of the same object's message; the class must match | Blood has other libraries | `../pkg/compare/reply.blood` |
| snapshot size | the `compressed_bytes` of a snapshot, if it is the true size in that side's `history.db` | depends on the compressor | `../pkg/compare/normalise.blood` |
| sqlite | page layout and row order; schema, pragmas, journal format and every row must match | the same database can have many byte forms | `oracle/src/files.rs` |
| gzip | the compressed bytes of a snapshot, and the two header bytes that name level and system; the unpacked bytes, the rest of the header with its flags, and what follows must match, and the stored size must be true | as above | `oracle/src/files.rs` |
| png | the compressed `IDAT` data; the pixels, every other chunk and the checksums must match | as above | `oracle/src/files.rs` |

A file that claims to be SQLite, gzip or PNG but isn't valid is compared by its bytes. One that can't be
opened is listed as unreadable, with its size, so it is a difference when only one side has it.

A scenario compares everything in the side's folder: the project and whatever lies beside it, empty
folders included. Not looked at: file times, owners, and the inside of the `runtime` folder (PID,
port and token of the daemon). JSON files, their key order and their last newline are compared as
bytes.

Timestamps are not ignored. Engine operations take the time as an argument, and `clock.c` is preloaded
into every `zonda` so that both sides read the same clock. Snapshot ids count up, so they match too.

## Known gaps of the harness

- Blood programs may not go through libc for the time. If a Blood `zonda` ignores `clock.c`, its
  timestamps differ and the scenario fails; it then needs its own way to read
  `$ZONDA_HARNESS_CLOCK`.
- A message of Zonda's own that travels inside a serde error counts as foreign text, so its wording
  is not compared. Neither is the line and column that serde_json reports. Give such a check its own
  operation.
- The command line has no error classes: a Blood `zonda` that prints a library's error with other
  words is reported as different.
- Exports render on the GPU of this machine. Another GPU, or none, may give other pixels, but both
  sides then run on the same one.
- Only PNG export is covered: no JPG, WebP, PDF, video, fonts or text layers.
- `proto.transaction` generates all 59 `Command` variants (each optional field present and absent,
  values at and just past every bound, each validation path, and missing, unknown, duplicated or
  wrongly typed fields), and `proto.diff` generates all 58 `DiffOp` variants, including the inverse
  shapes `zonda-engine` derives. Generated cases carry their variant tag, so the summary lists
  commands and diff variants with fewer than 50 successes; `ZONDA_PROTO_ALL=1` lists every one. A
  test in `pkg/compare/proto_check.blood` reads the variant lists from the frozen Rust source and
  fails if either has no generator row.
- What a program writes to stderr while it answers requests, and its exit code at the end, are not
  compared. For commands, both are.
- A crash that no single request explains fails the run, but its report can't name a case.
- What one side leaves outside its own folder, such as in `/tmp`, is not seen.
