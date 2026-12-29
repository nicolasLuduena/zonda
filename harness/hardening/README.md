# Release Hardening Harness (Crash, Full-Disk, Read-Only, Damaged Files & Forward Compat)

Reproducible end-to-end durability verification for `zondad` and project persistence.

## Usage

Build the binaries first:

```sh
tools/build-bin zondad.main -o out/zondad
tools/build-bin mock_acp.main -o out/zonda-mock-acp
```

Run the full suite (or any individual sub-suite):

```sh
harness/hardening/run all out/zondad
harness/hardening/run sigkill out/zondad --seed 246
harness/hardening/run enospc out/zondad
harness/hardening/run readonly out/zondad
harness/hardening/run damaged out/zondad
harness/hardening/run forward-compat out/zondad
```

## How reproducible fault injection works

`fault_preload.c` is compiled on demand into `$ZONDA_HARDENING_SCRATCH` as a tiny `LD_PRELOAD` shared
library scoped strictly to the target project folder (`ZONDA_FAULT_SCOPE_DIR`) and gated by an arm
file (`ZONDA_FAULT_ARM_FILE`):

- **Trace pass (`ZONDA_FAULT_LOG`)**: runs each critical mutation once and records every mutating
  libc filesystem syscall (`open`/`openat`, `write`/`pwrite`, `fsync`/`fdatasync`, `rename`/`renameat`/`renameat2`,
  `link`/`linkat`, `unlink`/`unlinkat`, `ftruncate`/`truncate`, `mkdir`/`mkdirat`).
- **Deterministic `SIGKILL` pass (`ZONDA_FAULT_KILL_AT=k`)**: kills `zondad` with a real kernel
  `SIGKILL` at exact reproducible syscall boundary `k` (with optional half-buffer partial writes via
  `ZONDA_FAULT_HALF_WRITE=1`), restarts a clean `zondad`, and verifies the project opens cleanly in
  the exact **BEFORE** or **AFTER** state — never half-written, with zero partial export files and
  byte-for-byte intact external source media.
- **Full disk (`enospc`)**: exercises all mutations under both deterministic `LD_PRELOAD` `ENOSPC`
  (works unprivileged on any Linux/CI container, including mid-write partial `ENOSPC`) and a genuine
  kernel-enforced size-limited `tmpfs` via `unshare -r -m` when user namespaces are permitted.
- **Read-only (`readonly`)**: exercises all mutations under `chmod 0555`/`0444` and verifies every
  action fails cleanly while all existing files stay byte-for-byte intact.
- **Damaged files (`damaged`)**: verifies truncated/corrupt `zonda.json`, `.zonda/undo_history.json`,
  `.zonda/history.db`, chat files (`.zonda/chats/*.json` + `.index.json`), and media files return
  clear errors and a clean recovery path without crashing or silently overwriting data.
- **Forward compatibility (`forward-compat`)**: verifies unknown `Project.ext` and `Variable.ext`
  namespaces, unsupported/legacy features, and unmodeled `DiffOp.Raw` undo entries survive edits
  elsewhere, snapshots, restores, undo/redo, exports, and restarts unchanged.
