# Replay harness

Runs Rust's frozen daemon (`crates/zondad/tests/`) and command-line (`crates/zonda/tests/`)
integration tests against any external `zondad` or `zonda` binary, without modifying anything in
`crates/` or `tests/`.

No Rust daemon and no Rust CLI is built, started or looked for: the programs under test are on
their own. What is built from the frozen sources is the tests, the library types they use, and the
stand-ins for agents and for Whisper (`zonda-mock-acp`, `zonda-mock-acp-left-out`,
`zonda-mock-whisper`).

## How it works

`blood/harness/replay/` is its own Cargo workspace referring to `../../../crates/zonda-*` by path.
At run time, `run` stages a working workspace under `$ZONDA_REPLAY_SCRATCH/ws`, symlinks `tests/`
and the frozen library crates, and copies the frozen integration test files into the scratch
workspace (only writing files whose bytes changed, so Cargo mtimes stay untouched).

- **Daemon shim (`crates/zondad/`):** re-exports `zondad_real::*` while replacing `start_daemon`,
  `start_daemon_with_http_policy`, and the `zondad` binary (`CARGO_BIN_EXE_zondad`) so every test
  launches `$ZT_DAEMON`. Startup checks (loopback bind, symlink `runtime_dir`, instance lock) are
  left to `$ZT_DAEMON` itself so security tests actually exercise the program under test.
- **CLI shim (`crates/zonda/`):** replaces the `zonda` binary (`CARGO_BIN_EXE_zonda`) with a tiny
  `exec` wrapper that launches `$ZT_ZONDA`.
- **Frozen library (`crates/zondad-real/`):** `crates/zondad` as a library only, for the client and
  the types that the tests use.

## Usage

Run the full daemon or CLI suite against any binary:

```bash
blood/harness/replay/run daemon /path/to/zondad
blood/harness/replay/run cli    /path/to/zonda
```

The CLI starts a daemon, and `acceptance_campaign_pack_e2e` exports with the CLI as well. `run`
takes the other program from the folder of `PROGRAM`, or from `ZONDA_DAEMON_BIN` or
`ZONDA_CLI_BIN`, and stops with exit code 2 when there is none.

### Running only a ticket's test files

Pass one or more test file names after `PROGRAM`. Bare names, `.rs` suffixes, and paths are all
accepted, and Cargo only builds the requested `--test` targets:

```bash
blood/harness/replay/run daemon /path/to/zondad \
    acceptance_daemon_security \
    acceptance_daemon_lifecycle_and_sync \
    daemon_edge_cases

blood/harness/replay/run cli /path/to/zonda \
    acceptance_daemon_cli.rs \
    crates/zonda/tests/acceptance_snapshot_cli.rs
```

Pass extra Rust `libtest` arguments (such as a single test filter or `--nocapture`) after `--`:

```bash
blood/harness/replay/run daemon /path/to/zondad acceptance_daemon_security -- --nocapture
blood/harness/replay/run daemon /path/to/zondad daemon_edge_cases -- --exact duplicate_headers_and_oversized_payload_rejected_cleanly
```

### Skipping left-out features (`--left-out`)

Pass `--left-out` (anywhere before `--`) when testing a daemon or CLI that omits the six Phase 2
left-out features (#209–#214: custom WGSL shader packs, external MCP passthrough, updater, PDF
export, social copy helpers, brand kits):

```bash
blood/harness/replay/run daemon --left-out /path/to/blood-zondad
blood/harness/replay/run cli    --left-out /path/to/blood-zonda
```

When `--left-out` is set:

1. Tests listed in [`skip.tsv`](./skip.tsv) (22 daemon tests) are skipped via
   `--skip <test_name>`.
2. For daemon runs, [`replay-adapt.patch`](./replay-adapt.patch) is applied with `--fuzz=0` to fresh
   scratch copies of `zonda-mock-acp`, `chat_support` and the 12 affected daemon test files (saving
   25 tests from the skip list: allowing the 40 kept MCP tools, leaving the brand kit step out of
   two whole agent turns, rewriting the export jobs WS test without PDF, rewriting the
   built-in-effects half of the shader reload test, leaving the dropped brand kit and social copy
   tools out of the MCP plugin test, giving the campaign from video to exports two color Variables of
   its own in place of the brand kit's and expecting its PDF export to be refused, looking for a refused brand kit among all plugins, and planting
   test secrets through `/v1/secrets/set` instead of `/v1/external-mcp/upsert`).
   `acceptance_campaign_pack_e2e`, `acceptance_render_frame_mcp` and
   `acceptance_turn_diff_and_snapshot_render` compare pictures
   with bundled-font text by the ADR-0008 tolerance (same bounding box within 2 px, mean difference
   under 2, PSNR of at least 30 dB); pictures without text must still match Rust's PNG byte for
   byte, and in the campaign so must every pixel above the text. If any hunk no longer fits, `run` stops immediately with exit code 2.
3. For CLI runs, [`cli-adapt.patch`](./cli-adapt.patch) is applied with `--fuzz=0` to fresh scratch
   copies of three CLI test files: the multi-page export test without PDF (#212), the WGSL
   render-frame test with a built-in effect (#209), and the text export test with the tolerance for
   letter edges of ADR-0008. The adapted files are built and run as `left_out__<name>` targets.

Without `--left-out`, neither adaptation patch is applied and nothing in `skip.tsv` is skipped.

### Exit codes

- `0`: all executed tests passed
- `1`: one or more tests failed
- `2`: usage, missing binary/file, lockfile mismatch, patch mismatch, or Cargo build error

## `ZT_LOOPBACK=1` contract

Seven daemon test files (`loopback=yes` in [`daemon.tsv`](./daemon.tsv)) spin up local mock HTTP
media providers on `127.0.0.1` and call `start_daemon_with_http_policy(..., HttpEndpointPolicy::allow_loopback_for_tests())`:

- `acceptance_audio_synth_e2e`
- `acceptance_image_gen_e2e`
- `acceptance_inpaint_edit_jobs`
- `acceptance_matte_segment`
- `acceptance_secrets_and_media_jobs`
- `acceptance_video_gen_media_tool`
- `inpaint_edge_cases`

The shim sets `ZT_LOOPBACK=1` in the daemon's environment **only** when the test requests
`allow_loopback_for_tests()`, and explicitly unsets `ZT_LOOPBACK` for every strict-policy daemon
launch so SSRF checks remain enforced. Any daemon tested with `run daemon` must allow loopback HTTP media endpoints when `ZT_LOOPBACK=1` is set and
refuse them otherwise.

## Warm cache and no-rebuild behavior

- Scratch and staged workspace default to `${XDG_CACHE_HOME:-$HOME/.cache}/zonda/replay`
  (override with `ZONDA_REPLAY_SCRATCH`).
- Cargo build artifacts default to `$ZONDA_REPLAY_SCRATCH/target` (override with
  `CARGO_TARGET_DIR`).
- Staging compares file contents before writing, so repeat runs touch zero timestamps.
- Adapted `--left-out` targets compile into separate `left_out__*` test binaries and a separate
  `zonda-mock-acp-left-out` binary inside the same target directory, so switching `PROGRAM` or
  toggling `--left-out` does not invalidate compiled test binaries.
- Every run prints `rebuilt=N` from Cargo's JSON artifact stream (`fresh == false`); a second run
  with the same scratch directory reports `rebuilt=0`.
- Two concurrent runs cannot share the same `ZONDA_REPLAY_SCRATCH` (guarded by `flock`); give each
  concurrent run its own `ZONDA_REPLAY_SCRATCH`.

## Environment variables

| Variable | Default | Purpose |
|---|---|---|
| `ZONDA_REPLAY_SCRATCH` | `~/.cache/zonda/replay` | Staged workspace, lock, and per-run temp dirs |
| `CARGO_TARGET_DIR` | `$ZONDA_REPLAY_SCRATCH/target` | Shared Cargo build cache |
| `ZONDA_REPLAY_JOBS` | `8` | Parallelism passed to `cargo -j` |
| `ZONDA_REPLAY_TEST_THREADS` | `6` | Threads passed to each test binary (`--test-threads`) |
| `ZONDA_REPLAY_TIMEOUT` | `300` | Per-test-file timeout in seconds |
| `ZONDA_DAEMON_BIN` | `zondad` beside `PROGRAM` | For `run cli`, the `zondad` that the CLI starts |
| `ZONDA_CLI_BIN` | `zonda` beside `PROGRAM` | For `run daemon`, the `zonda` that the campaign test runs |

## Flaky test handling

`daemon_edge_cases::mirror_applies_all_diff_op_variants_identically_to_server_snapshot` can fail
intermittently across a wall-clock second boundary. If it is the **only** failing test in
`daemon_edge_cases`, `run` retries that exact test once instead of skipping it.

## Coverage tables (`daemon.tsv` and `cli.tsv`)

- [`daemon.tsv`](./daemon.tsv) lists all 68 files (234 tests) in `crates/zondad/tests/`, the
  HTTP/WS routes each file needs, whether it requires `ZT_LOOPBACK=1`, how many tests `--left-out`
  skips, and the **42 tests** (across 5 direct-only files and 15 mixed files) that call Rust types
  directly (`UserSecretStore`, `MediaJobManager`, `ExportJobManager`, `CommandRegistry`,
  `ChatManager`, `DocumentMirror`, `apply_diff_ops`, inpaint mask functions, `OffscreenGpu`, etc.)
  and therefore prove nothing about `$ZT_DAEMON`.
- [`cli.tsv`](./cli.tsv) lists all 28 files (59 tests) in `crates/zonda/tests/`. The 26 files (45
  tests) that launch `zonda` are run by `run cli`; the 2 repo-metadata files
  (`acceptance_ci_workflow`, `acceptance_workspace_architecture`, 14 tests) never invoke `zonda`
  and are excluded.
