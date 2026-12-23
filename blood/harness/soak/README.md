# Two daemons, one project

Blood's `zondad` edits projects itself and passes on what its engine lacks, so two processes write the
same files ([ADR 0007](../../docs/adr/0007-blood-daemon-proxy.md)). These two programs check that nobody notices.

```
blood/harness/replay/run build-rust                       # zondad-rust and zonda-rust
cd blood && tools/heavy tools/blood build zondad.main -o out/zondad
harness/soak/run check out/zondad .../zondad-rust
tools/heavy harness/soak/run soak out/zondad .../zondad-rust --minutes 10 --cli .../zonda-rust --cli out/zonda
```

`check` takes the same steps with Rust's daemon alone and with Blood's, and compares answers and events byte
by byte, except for folders, times, snapshot names and packed sizes. Then it stops the Rust daemon with
`SIGSTOP`: what Blood answers itself still works, and what it passes on waits. It also looks for
descriptors that the Rust daemon inherited, and kills Blood's daemon to see that nothing stays behind.

`soak` lets 22 clients edit two projects at once: over HTTP, as an agent, and with each `--cli` in a process
per edit. Every answered edit is written down with its revisions. In the end these must hold, or it fails:

- the revisions of a project have no gap and no repetition, and each belongs to one answered edit;
- replaying the edits in that order with a model that knows neither daemon (`model.py`) gives the file on
  disk, and at every revision what each read showed;
- no answer is older than an edit that was answered before the question;
- every follower got every edit once, in order, and was never told to start over;
- both daemons give the same answer in the end, and so does a new daemon.

It uses only Python's standard library. Work files go to `$ZONDA_SOAK_SCRATCH` (default
`$ZONDA_HARNESS_SCRATCH/soak`) and stay when it fails. A `zonda` gives up after a few seconds, and the
soak then can't know whether the edit was done. A disk shared with other builds can be that slow at
`fsync`; use a folder in memory then.
