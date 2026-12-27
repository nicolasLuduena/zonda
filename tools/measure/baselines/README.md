# Hardware-Scoped Performance Baselines

Each JSON file in this folder is a recorded baseline for one specific hardware profile (`<hardware_id>.json`), produced by:

```sh
tools/measure/release-bench --repeat 3 --write-baseline
```

## Rules (#248)

- Baselines are matched strictly by `hardware_id` (architecture, CPU model, primary GPU adapter, and Vulkan driver). `release-bench` refuses to compare results across different hardware.
- Budgets are fixed in `tools/measure/release_bench_lib/budgets.py` and are **never** loosened to pass. Any unmet budget is reported plainly and tracked in its own issue.
- Timing gates never run in CI (where the GPU is emulated). Only pure unit/comparator tests (`tools/measure/test_release_bench.py`) run in CI via `tools/test-tools`.

## Recorded Baselines & Known Unmet Budgets

- `x86-64-amd-ryzen-9-7940hs-w-rad-amd-radeon-rx-7700s-radv-c7c20606.json`
  - **Hardware:** AMD Ryzen 9 7940HS (16 logical cores) + AMD Radeon RX 7700S (`radv`, Mesa 26.3.1), headless Sway 1.12 @ 120 Hz.
  - **Capture caveat:** Initial baseline was captured on a shared workstation running concurrent agents (`load_1m` 8.19–22.63 during runs), which elevated spread and inflated `playback_120hz` (`runs 2–3`) and `export_10min_1080p` (`steady_rss_slope_mb_per_min` 5.13 MB/min while `peak_rss_mb` held completely flat at 1106.82–1107.07 MB). Re-run `tools/measure/release-bench --repeat 3 --write-baseline` on an idle machine before release cutover (#217 Track H).
  - **Genuine unmet budget (independent of host load):** `edit_during_playback` fails `audio_gaps == 0` with `8–9` audible silence dropouts across 10 live split/undo edits (`speaker_clock_jitter: 0`). Tracked in **#369** (`apps/player/film.blood` `Film.edit` tears down decoder lanes and re-cues audio on contiguous clip split/undo).
