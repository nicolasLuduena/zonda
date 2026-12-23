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

`bench` and `sync` take `--film N`: the same clips as a composition of N video tracks, played by `player.Film` as the app does, with every picture drawn by `render`.

A file of spans says `duration T`, then `span TIMELINE_IN DURATION SOURCE_IN PATH` for each clip, all in ticks (705,600,000 per second).

They need FFmpeg, PipeWire, WirePlumber, Python 3, a C compiler and weston. If weston is not installed, unpack its package into a folder and set `ZONDA_WESTON` to that.

**The private screen and speaker aren't steady.** They run at normal priority, so on a busy machine they start a cycle late. The speaker then loses a buffer or two of 10.7 ms, and the screen repeats a picture. Where that hits the edge of a beep or a flash, `sync` shows it. Otherwise the difference is 0.0 ms, or 0.5 ms for a beep that starts playback and so is faded in.

weston has a timer in place of a display. When that is more than 1.5 ms late, it counts all later refreshes from the late moment, which moves them by 1.6 ms or more for good. A display does not do that, so `screen-clock.c` puts them back. `ZONDA_UNSTEADY=1` leaves it: a picture can only change on a refresh, so up to half of one (4.2 ms at 120 Hz) then stays between picture and sound until the next start.

Timings vary with what else the machine does: repeat them, and use `bench --beside` to run another player in between.
