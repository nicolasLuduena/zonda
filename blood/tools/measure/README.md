# Measuring the player

Is it right, is it fast, and is the sound with the picture? Every tool explains itself at the top of its file.

| Tool | Answers |
|---|---|
| `spans-check` | Does `apps/player` choose the frames and samples that the Rust code does? Builds the player and the Rust side (`harness/media`), so run it first. `--footage DIR` adds cuts through your own files |
| `live-check SPANS` | Is what reaches the screen and speaker during real playback the same? |
| `bench` | How long does a refresh take at 120 Hz, also right after a cut? |
| `sync` | How far is the sound from the picture? |
| `latency SPANS` | Do pictures reach the screen in the refresh the player aimed at? |
| `private COMMAND` | Runs a command with a screen and speaker of its own. `live-check`, `bench`, `sync` and `latency` start themselves this way |
| `make-media DIR` | Makes the test clips. They stay out of git |
| `offer` | Hands one file to another machine |

A file of spans says `duration T`, then `span TIMELINE_IN DURATION SOURCE_IN PATH` for each clip, all in ticks (705,600,000 per second).

They need FFmpeg, PipeWire, WirePlumber, Python 3, a C compiler and weston. If weston is not installed, unpack its package into a folder and set `ZONDA_WESTON` to that.

Timings vary with what else the machine does: repeat them, and use `bench --beside` to run another player in between.
