# Relink and consolidate against Rust, and killed at every step

```
blood/harness/relink/run              # everything, about 20 seconds once Rust is built
blood/harness/relink/run CASE...      # only these cases
```

Exit code 0: equal and whole, 1: not, 2: nothing was checked. Builds and work files go to
`$ZONDA_HARNESS_SCRATCH/relink` (default `~/.cache/zonda/harness/relink`).

**Compared with Rust.** Each case makes a project with files around it and runs one request twice in the
same place: with `zonda-relink-oracle` (the frozen `zonda-media` and `zonda-engine`, called as `zondad`
calls them) and with `apps/media_import`. The printed result, the diff or error kind and message, the exit
code, and every file, link, folder and permission must be the same. On both sides the files that were there
must keep their inode, time and link count, and no temporary file may stay. Two things are ignored: the
random part of a temporary file's name in an error, and Rust's `(os error N)` inside an error of the
document or engine.

**Killed.** `kill.c` is loaded into the real `media_import` and sends SIGKILL at call 1, 2, 3, .. of those
that change the disk; a write that is hit stores half of its bytes. After each kill, `zonda.json` and
`undo_history.json` must each be the old or the new one byte for byte, Rust must be able to open the
project and miss no more files than before, every file that was there must be untouched, and every new file
in `assets/` must be complete, other than temporary ones. Then the same request runs again and has to
finish the work.

A SIGKILL loses nothing that the kernel already has, so this is no test of a power cut. The tests in
`apps/media_import/crash_tests.blood` check that a failed `fsync` of a file or folder stops the request.
