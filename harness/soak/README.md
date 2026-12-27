# Many clients, one project

These two programs check that Blood's `zondad` loses no edit and tells everyone of each.

```
tools/build-bin zondad.main -o out/zondad
tools/build-bin zonda_cli.main -o out/zonda
tools/build-bin zonda_ui.main -o out/zonda_ui
tools/build-bin mock_acp.main -o out/zonda-mock-acp
harness/soak/run check out/zondad
tools/heavy harness/soak/run soak out/zondad --minutes 10 --cli out/zonda
harness/soak/run studio out/zondad --ui out/zonda_ui --mock-acp out/zonda-mock-acp --minutes 60 --out out/soak-60m
```

`check` takes about 60 steps with one client: edits, undo, snapshots, transcripts, an agent's edit and
changes by another program. It compares what was answered, what two followers heard and what is on disk.
Then another program changes the files 60 times at any moment, and followers must hear of every such change.
A new project whose `.gitignore` is a pipe must be refused at once, and a killed daemon must lose nothing.
Agents and media tools must get no file that the daemon has open, not even one that it was started with.

`soak` lets 18 clients edit two projects at once, over HTTP and as an agent, and for each `--cli` one more per
project, in a process per edit. Every answered edit is written down with its revisions. In the end these must
hold, or it fails:

- the revisions of a project have no gap and no repetition, and each belongs to one answered edit;
- replaying the edits in that order with a model that knows nothing of the daemon (`model.py`) gives the file on
  disk, and at every revision what each read showed;
- no answer is older than an edit that was answered before the question;
- every follower got every edit once, in order, and was never told to start over;
- the daemon answers what is on disk in the end, and so does a new daemon.

It uses only Python's standard library. Work files go to `$ZONDA_SOAK_SCRATCH` (default
`$ZONDA_HARNESS_SCRATCH/soak`) and stay when it fails. A `zonda` gives up after a few seconds, and the
soak then can't know whether the edit was done. A disk shared with other builds can be that slow at
`fsync`; use a folder in memory then.
