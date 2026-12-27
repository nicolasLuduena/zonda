# Phase 1 Gate Report: Zonda Timeline in Blood

**Baseline oracle:** Rust at `3b04b1d` (`crates/` and `tests/` unchanged)  
**Measured against:** `blood-main` at `aca2feb` (Phase 1 Tickets 1–9 complete; Phase 2 core `doc` additions also present on `blood-main`)  
**Reproduce all 6 checks:** `blood/tools/measure/gate [--project <project-dir>]`  
**Try the app:** see `apps/timeline/README.md` (removed; superseded by `apps/zonda_ui`)

## Verdict Summary

| # | Gate | Goal | Measured Result | Verdict |
|---|---|---|---|---|
| 1 | Same edit both ways | Byte-identical files, 10-tick `0/255` pixel match, cross-open both ways | 54/54 checks, 23 steps byte-exact, 10/10 ticks `0/255` (`0` diff px), both UIs open & render | **PASS** |
| 2 | Speed (1080p60 @ 120 Hz) | Fits 8.33 ms refresh budget (`~0.5 ms` idle target), no missed cut frames | Moderate load (`5.3–8.9`): `0.91 ms` med / `5.29 ms` p99 (`timeline`: `1.10 ms` med / `4.71 ms` p99, `0` missed on live cuts). Heavy load (`20–25`): `2.13 ms` med / `28.61 ms` p99 | **PASS (moderate load)** / **degrades under host saturation** |
| 3 | A/V sync (5 × 5 runs) | `<= 4.0 ms` across all 5 scenarios, `0` wrong pictures | `0.50–0.52 ms` worst across all 25 runs (`0` wrong pictures) | **PASS** |
| 4 | Code size (D5) | Honest Blood/Rust ratio by crate; Player C & Blood separate | `8,147 / 5,386 = 1.51x` (`1.41x` pure Phase 1 `doc`); Player: `361` Blood + `793` C | **MEASURED** |
| 5 | 1-line edit rebuild | Dev & release side-by-side vs frozen Rust | Blood `3.55–9.78 s` dev / `2.25–3.62 s` rel vs Rust `13.01–29.37 s` dev / `35.10–75.69 s` rel | **MEASURED (Blood 2–34× faster)** |
| 6 | Full comparison harness | `blood/tools/heavy blood/harness/run`: `0` failures | **629,992 comparisons, 0 failures** (`30.9 s`) | **PASS** |

---

## 1. Same Edit Both Ways

- **Project tested:** Copy of the two-clip 1080p trial footage project (`Trial Footage Cut`, original never mutated).
- **Scripted edit parity (`blood/apps/timeline/same-as-rust`):** `54 of 54` self-test checks passed; `23` steps (`7` commit, `8` undo, `8` redo) replayed against Rust `zonda tx apply` / `undo` / `redo` at identical timestamps.
  - `zonda.json`: `4,539` bytes — byte-for-byte identical.
  - `.zonda/undo_history.json`: `8,089` bytes — byte-for-byte identical.
  - Undoing all edits restored the original `zonda.json` byte-for-byte.
- **Rendered frame parity (`zonda render-frame`):** Evaluated both the Blood-edited and Rust-edited copies at **10 distinct ticks** spanning `[0, 5691839999]` (`1920×1080` = `2,073,600` px/frame): **`0/255` max channel diff and `0` differing pixels** on all 10 frames.
- **Cross-app visual inspection (`tools/desk`, `1280×800` @ 120 Hz):**
  - Frozen Rust `zonda-ui` opened the Blood-edited folder cleanly (`Rev 24`, `00:00:01.716 / 00:00:19.933`, `YUV420P · Frame 0051`, all 4 edited clips aligned on the Video lane).
  - Blood `timeline` opened the Rust-edited folder cleanly, displaying the exact same 4 clips, active `Undo` state, and crisp decoded video frame at `00:00:01.716`.

## 2. Speed (1080p60 at 120 Hz — 8.33 ms budget)

Measured on a 16-thread shared workstation running concurrent background workers, using a private 120 Hz headless Wayland compositor (`weston` + `screen-clock.c`) and PipeWire sink with `bench-1080p60.mp4` across a cut every 1.5 s.

| Workload (1,200 refreshes, 1920×1080 @ 120 Hz) | Host load | Median | p99 | Max | Missed refreshes | Late frames | Audio gaps |
|---|---:|---:|---:|---:|---:|---:|---:|
| `player_check` window (3 runs, moderate load) | 6.1–6.4 | **0.820–0.946 ms** | **4.183–5.292 ms** | 7.55–13.73 ms | 0 / 3 / 5 (of 1,200) | 0 | 0 |
| `timeline` window — playing, all in view | 5.3 | **1.100 ms** | **4.711 ms** | 12.95 ms | — | 0 | — |
| `timeline` window — playing, zoomed in | 5.3 | **0.841 ms** | **2.570 ms** | 5.63 ms | — | 0 | — |
| `timeline` window — zooming while playing | 5.3 | **1.170 ms** | **9.188 ms** | 16.92 ms | — | 0 | — |
| `timeline` window — live cuts (`10` edits / 600 frames) | 8.9 | **0.856 ms** (`0.791 ms` on edit) | **2.321 ms** (`1.467 ms` on edit) | 4.48 ms | **0** (`0` on edit) | 0 | **0** |
| `player_check` window (3 runs, saturated host) | 20.0–23.2 | 2.081–2.212 ms | 11.96–28.61 ms | 25.17–64.13 ms | 44 / 94 / 138 | 0 / 0 / 86 | 0 |
| `timeline` window — playing, all in view (saturated) | 25.3 | 1.394 ms | 8.144 ms | 27.49 ms | — | 0 | — |

**Fault / caveat reported plainly:** Even under moderate background load (`5–6`), median refresh cost is `~0.9 ms` (`~1.1 ms` in the full `timeline` window) rather than the idle `~0.5 ms` prototype baseline, and `zooming while playing` had a `9.19 ms` p99 spike. Under heavy CPU oversubscription (`load 20–25`), normal-priority Weston/player threads miss refreshes (`p99` up to `28.6 ms`). Live cuts never notify the player (`0` restarts, `0` sound gaps; key-to-disk-save median `16.70 ms` on the background worker thread).

## 3. Audio/Video Sync (5 Runs Each, Limit 4.0 ms)

Measured with `flash-and-beep.mp4` at 120 Hz against `beep-probe` on private PipeWire (`sound − picture`, in ms):

| Scenario | Runs | Worst \|error\| | Wrong pictures | Host load | Verdict |
|---|---:|---:|---:|---:|---|
| From the start (`start`) | 5 | **0.52 ms** | 0 | 16.0–18.3 | **PASS** |
| Across a trimmed cut (`trimmed_cut`, 5 s trimmed out at `t=3s`) | 5 | **0.52 ms** | 0 | 10.3–15.0 | **PASS** |
| After a cut (`after_cut`, `set_spans` split mid-playback) | 5 | **0.51 ms** | 0 | 9.9–11.2 | **PASS** |
| After an undo (`after_undo`, `set_spans` restore mid-playback) | 5 | **0.52 ms** | 0 | 11.5–12.9 | **PASS** |
| After a seek (`after_seek`, 6 seeks playing & paused) | 5 | **0.52 ms** | 0 | 10.8–12.7 | **PASS** |

All 25 runs passed by a ~7.7× margin. Steady-state flashes measured `-0.02` to `+0.06 ms`; the `~0.50 ms` reading occurs solely on the first flash after a start or seek due to the intentional 5 ms audio fade-in ramp.

## 4. Code Size (`blood/tools/count-lines`)

Non-blank, non-comment, non-test, non-proof code lines over the Phase 1 D5 items (Verus proofs stripped from Rust):

| Crate (D5 scope) | Blood | Rust | Blood / Rust | Notes |
|---|---:|---:|---:|---|
| `zonda-time` | 827 | 526 | **1.57×** | `591` lines are strict streaming JSON (`time/json.blood`); core time arithmetic is `236` vs `485` (`0.49×`) |
| `zonda-doc` | 3,551 | 1,962 | **1.81×** | Includes `529` net lines added to `project`/`composition`/`json` in Phase 2 D1–D3; pure Phase 1 (`8269baa` + `eval.blood`) was `3,022 / 1,962 = 1.54×` |
| `zonda-proto` | 1,186 | 509 | **2.33×** | Manual JSON encode/decode + strict bounds (Rust uses `serde` derive) |
| `zonda-engine` | 1,741 | 1,661 | **1.05×** | Logic-heavy (`CommandBus` + atomic `ProjectStore` + `undo_history.json`) |
| `zonda-ui` (rules) | 842 | 728 | **1.16×** | Timeline snapshot, split/trim builders, snapping, playback loop rules |
| **D5 total** | **8,147** | **5,386** | **1.51×** | (`1.41×` excluding Phase 2 `doc` additions) |

**Separate components (no direct D5 Rust counterpart):**
- `apps/timeline` window shell (`view`/`draw`/`main`/`session`/`worker`): **1,098 Blood** (plus `600` Blood in `bench`/`selftest`/`sources`, excluded from production totals)
- `apps/player` (**Blood** `player`/`schedule`/`grid`): **361 Blood**
- `apps/player` (**C** `decode.c`/`sound.c`/`media.h`): **793 C** (`1,154` total Blood + C)

**Takeaway:** Pure domain logic in Blood is roughly `0.5×–1.15×` Rust's size. The `1.5×` overall overhead comes almost entirely from hand-written strict JSON parsers/serializers needed to replicate `serde_json`'s exact error classes without derive macros.

## 5. Build Time After a One-Line Edit

Measured in an isolated detached git worktree (`load 11.0`) with warm dev/release caches and a fresh per-run nonce in every edit so `sccache` never replays cached builds. Rust rebuilds the real binary linking the edited crate (`zonda-ui` for `time`/`window`; `zondad` for `engine`, since `zonda-ui` does not link `zonda-engine` per ADR-0001).

| Edited package | Blood dev (`timeline`) | Rust dev (bin) | Blood release (`timeline`) | Rust release (bin) | Blood `pkg/` check | Rust crate-only (dev / rel) |
|---|---:|---:|---:|---:|---:|---:|
| `time` (`ticks`) | **9.78 s** | 29.37 s (`zonda-ui`) | **2.25 s** | 75.69 s (`zonda-ui`) | 1.83 s | 1.59 s / 0.80 s |
| `engine` (`timeline`) | **3.55 s** | 24.30 s (`zondad`) | **3.25 s** | 42.02 s (`zondad`) | 2.78 s | 2.68 s / 12.65 s |
| `window` (`view` / `timeline`) | **6.96 s** | 13.01 s (`zonda-ui`) | **3.62 s** | 35.10 s (`zonda-ui`) | — | — |

**Caveats:** (1) Blood `--release` rebuilds (`2.25–3.62 s`) are consistently faster than Blood dev rebuilds (`3.55–9.78 s`). (2) Rust `zonda-ui` (~67k lines) and `zondad` (~37k lines) are full-scope binaries, whereas Phase 1 Blood `timeline` is smaller (~11k lines plus vendored `ui`); how Blood incremental build times scale to full Zonda size remains unproven until Phases 2–3 complete.

## 6. Full Comparison Harness

`blood/tools/heavy blood/harness/run` (seed 1):
- **Total:** **629,992 comparisons, 0 failures** (`30,857 ms` comparison runtime; `178.7 s` wall clock including lock/build checks).
- Covers 70 operations (67 Rust-vs-Blood + 3 Rust-vs-Rust for unported full-proto/bus ops) and 4 folder scenarios (including bidirectional Rust↔Blood `scenario timeline` across 13 steps and `scenario chats`).

## 7. What No Automated Test Covers

- **Real hardware:** physical displays (variable refresh rate, fractional HiDPI scaling, multi-monitor), physical speakers, and high-latency/Bluetooth audio sinks.
- **X11 presentation timing:** all private compositor runs use headless Wayland (`weston` / `sway`); X11 lacks presentation feedback and relies on the guessed-refresh fallback.
- **Long-session stability & scale:** multi-hour timelines, hundreds of clips, and Blood build times once the full Phase 2–3 UI and daemon reach Rust's codebase size.
