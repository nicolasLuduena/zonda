# 0004. A comparison harness decides when a port is done

## Context

Zonda is ported from Rust to Blood piece by piece. The Rust version is frozen and is the
specification, but its tests don't state everything it does, and translated tests repeat the
translator's misunderstandings. Each ticket needs a check that doesn't depend on who wrote it. Users
also need projects written by one version to open in the other.

## Decision

`blood/harness/run` gives both versions the same work and fails on any difference.

- **Two seams.** Requests in, JSON out, for functions and `zonda-proto` transactions; and project
  folders after each step of a scenario, for files, the CLI and exports.
- **One small program per side**, reading a JSON request per line. The Rust one is its own cargo
  workspace with path dependencies on the frozen crates and a pruned copy of their lock file, so
  `crates/` stays untouched. It is built in release, because that is what ships.
- **Exact by default.** Six normalisations exist, each listed with its reason in
  `blood/harness/README.md`, and the summary counts the ones applied to answers. Each is as narrow as
  its reason: a library's wording is ignored only in the error object that names it, and a snapshot's
  compressed size only where it is true. Time is made equal with a preloaded clock rather than
  ignored.
- **Both answers are read before they are compared.** Each must be JSON of the right form with the
  number of its request, and no number is used twice. What a rule ignores leaves a hole that no output
  of a side can imitate. In a scenario, everything in the folder of a side is compared, not only the project.
- **Each side opens the other's files**, from the first scenario on.
- **The harness has to prove itself.** It fails on zero cases, on crashes and hangs even when both
  sides do the same, on cases it had to leave out, and on a generator of which less than a tenth
  succeeds. For the last, every operation has its own number of cases rather than a share of a total,
  so adding one never thins out another. `--selftest` runs the whole driver against damaged files and
  against programs that misbehave, and `run mutants` plants bugs in the Blood code that the generated
  cases must catch.
- **An intended difference is a committed case with a reason.** It passes only while Rust refuses and
  Blood accepts, so it can't outlive its cause or hide another error.
- **One file per crate on each side**, so tickets that port different crates can run at the same time.
- **The driver is written in Blood** (`pkg/compare`, beside the Blood side in `pkg/subject`, so building them never loads `ui`). File formats (SQLite, gzip, PNG) are read by the Rust program,
  whichever side wrote them. That avoids trusting a Blood decoder to judge a Blood encoder.

## Alternatives rejected

- *Linking Rust into the Blood driver, or the reverse:* a crash or hang on one side would end the
  whole run, and the frozen crates would need a C interface.
- *Recorded golden files:* they go stale, hold only the cases someone thought of, and can't be
  extended with a seed.
- *A driver in Python or Rust:* less work with less risk, but process handling, JSON and timeouts in
  Blood are needed for the port anyway, and one tool chain is enough for later workers.
- *Comparing file bytes:* two correct SQLite or PNG writers differ in bytes.
- *Ignoring timestamps:* it would hide a wrong or missing `updated_at`.

## Consequences

- A ticket names its operations; the reviewer runs one command.
- Until an operation is ported it runs Rust against Rust, which proves only that the answer is
  repeatable. The output says so.
- What no operation or scenario reaches is not compared. The summary shows the error kinds that were
  seen, but nothing measures coverage of the Rust code.
- The harness needs both tool chains and Linux, since the clock is replaced with `LD_PRELOAD`.
