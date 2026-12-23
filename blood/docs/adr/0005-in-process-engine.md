# 0005. In Phase 1 the timeline window holds the engine itself

**Temporary.** It ends when the window becomes a client of the daemon.

## Context

ADR-0001 of the whole project (`docs/adr/` at the repository root) forbids the user interface to use
the engine: every change goes to the daemon `zondad` as a command, and the window keeps a copy that it
only reads. That is what lets the window, the command line and agents work on one project.

Phase 1 has to show that cutting *feels* right in Blood. Blood had no daemon and no client when its
tickets were cut, and neither says anything about the feel.

## Decision

`apps/timeline` opens the project with `zonda.engine` in its own process, in one file.

- **`session.blood` alone imports the engine.** It opens the folder, reads the wall clock and saves. The
  rest of the window sends it a `zonda.proto.Transaction`, an undo or a redo, and gets back what the
  daemon would send: a `DocumentDiff`, the revision and a `Project` to read. The dependency in
  `package.blood` is for that file.
- **A thread of its own holds the session** (`worker.blood`). A commit waits for the disk: 17 ms from
  key to saved edit on an idle machine, and once 14 seconds on a very busy one. A refresh at 120 Hz has
  8 ms. So the window sends an edit, goes on drawing, and takes the answer when it comes. The daemon will
  be on the other side of the same two channels.
- **Every edit is saved before it is answered**, in the files and the format of the Rust version.
  Closing the window waits for the last one.
- **Before each change the files are compared with what was last seen.** The Rust app, the command line
  or an agent may have changed the project meanwhile. The session keeps the SHA-256 of `zonda.json` and
  `.zonda/undo_history.json`; if either differs, the folder is read again, the edit is not made, and the
  window says so. Edits that were on their way when that happened are dropped too, as they were meant for
  the older project.

## Alternatives rejected

- *Starting the Rust daemon and speaking HTTP to it:* it measures the wrong program, and its client would
  have been written before Blood's.
- *Committing on the drawing thread:* simpler, but every edit during playback would miss refreshes.
- *Watching the folder:* another program's change would show at once instead of at the next edit. It
  needs a thread and a new C interface, and the daemon's events replace it.
- *A lock file:* the Rust version is frozen and wouldn't respect it.

## Consequences

- **A gap stays.** A program that writes between the comparison and our own write, a few milliseconds,
  loses its change. Only the daemon can close it, by being the one writer. Until then, don't edit a
  project in two programs at the same time.
- Another program's change shows only at the next edit, undo or redo.
- **What is thrown away** is `session.blood`, about 120 lines, and one dependency in `package.blood`.
  With `zonda.client` in its place, `Session.open` becomes
  following a project, `Session.change` becomes a request, and `Reloaded` becomes the answer to a
  conflict of revisions or a `resync_required`. The view, the player, the drawing and `edits.blood` don't
  change.
- No other package may take this as an example. `apps/zonda_ui` goes through `zonda.client`.
