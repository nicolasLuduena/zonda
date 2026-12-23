# Measuring the player

Is it right, is it fast, and is the sound with the picture? Every tool explains itself at the top of its file.

| Tool | Answers |
|---|---|
| `spans-check` | Does `apps/player` choose the frames and samples that the Rust code does? Builds the player and the Rust side (`harness/media`), so run it first. `--footage DIR` adds cuts through your own files |
| `live-check SPANS` | Is what reaches the screen and speaker during real playback the same? |
| `bench` | How long does a refresh take at 120 Hz, also right after a cut? |
| `sync` | How far is the sound from the picture: at the start, after a loop, a seek, `set_spans`, a long pause, or a sound server that slept? How soon after a call? |
| `scrub` | Do 200 random seeks show Rust's frames, and does any thread or file stay open? |
| `latency SPANS` | Do pictures reach the screen in the refresh the player aimed at? |
| `private COMMAND` | Runs a command with a screen and speaker of its own. `live-check`, `bench`, `sync`, `scrub` and `latency` start themselves this way |
| `make-media DIR` | Makes the test clips. They stay out of git |
| `offer` | Hands one file to another machine |

A file of spans says `duration T`, then `span TIMELINE_IN DURATION SOURCE_IN PATH` for each clip, all in ticks (705,600,000 per second).

They need FFmpeg, PipeWire, WirePlumber, Python 3, a C compiler and weston. If weston is not installed, unpack its package into a folder and set `ZONDA_WESTON` to that.

**The private screen and speaker aren't steady.** They run at normal priority, so on a busy machine they start a cycle late. weston then moves its whole beat, usually by 1.6 to 3.7 ms, and the speaker loses a buffer of 5.3 ms. `sync` shows either as a step that stays until the next one. The player follows the sound, and a picture can only change on a refresh, so after such a step up to half a refresh (4.2 ms at 120 Hz) stays. Without one the difference is 0.0 ms, or 0.5 ms for a beep that starts playback and so is faded in.

Timings vary with what else the machine does: repeat them, and use `bench --beside` to run another player in between.
