# Measuring the player

Is it right, is it fast, and is the sound with the picture? Every tool explains itself at the top of its file.

| Tool | Answers |
|---|---|
| `release-bench` | Runs all 7 release-hardening benchmarks (`#248`) on a private headless Sway desktop (`tools/desk`), writes JSON & Markdown reports, enforces fixed budgets, and compares against hardware-scoped baselines in `baselines/` (failing on broken budgets or >15% regressions). Uses `--film 4` (1 base 1080p60 track + 3 overlays) for `playback_120hz`, `beep-probe 960` (20 ms gap threshold) + `max_ms < 8.33 ms` for `edit_during_playback`, and `player_check --offscreen --sound --log` for `av_sync` (real PipeWire output without wlroots headless timer drift; display latency is checked separately by `latency`). Refuses to run timing gates in CI / emulated GPUs. |
| `bench` | How long does a refresh take at 120 Hz, also right after a cut? |
| `sync` | How far is the sound from the picture: at the start, after a loop, a seek, `set_spans`, a long pause, or a sound server that slept? How soon after a call? |
| `latency SPANS` | Do pictures reach the screen in the refresh the player aimed at? |
| `private COMMAND` | Runs a command with a screen and speaker of its own. `bench`, `sync`, and `latency` start themselves this way |
| `make-media DIR` | Makes the test clips. They stay out of git |
| `offer` | Hands one file to another machine |
| `test_release_bench.py` | Pure deterministic unit tests for `release-bench` (hardware fingerprinting, repeat spread, budgets, +15% regression comparator, parsers, and CI guard). Safe in CI. |

`bench` and `sync` take `--film N`: the same clips as a composition of N video tracks, played by `player.Film` as the app does, with every picture drawn by `render`.

A file of spans says `duration T`, then `span TIMELINE_IN DURATION SOURCE_IN PATH` for each clip, all in ticks (705,600,000 per second).

They need FFmpeg, PipeWire, WirePlumber, Python 3, a C compiler and weston. If weston is not installed, unpack its package into a folder and set `ZONDA_WESTON` to that.

**The private screen and speaker aren't steady.** They run at normal priority, so on a busy machine they start a cycle late. The speaker then loses a buffer or two of 10.7 ms, and the screen repeats a picture. Where that hits the edge of a beep or a flash, `sync` shows it. Otherwise the difference is 0.0 ms, or 0.5 ms for a beep that starts playback and so is faded in.

weston has a timer in place of a display. When that is more than 1.5 ms late, it counts all later refreshes from the late moment, which moves them by 1.6 ms or more for good. A display does not do that, so `screen-clock.c` puts them back. `ZONDA_UNSTEADY=1` leaves it: a picture can only change on a refresh, so up to half of one (4.2 ms at 120 Hz) then stays between picture and sound until the next start.

Timings vary with what else the machine does: repeat them, and use `bench --beside` to run another player in between.
