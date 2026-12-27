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
  - **Capture commit & load:** Captured from clean tree `ff370f0f` (`git_dirty: false`) with `--repeat 2 --playback-frames 1200 --export-secs 600` on a shared workstation (`load_1m` 5.59–5.74). Five of seven benchmarks (`cold_start`, `av_sync`, `scroll_timeline_1h`, `scroll_chat_500`, `export_10min_1080p`) pass all budgets outright. Re-run `tools/measure/release-bench --repeat 3 --write-baseline` on an idle machine before release cutover (#217 Track H).
  - **Unmet budgets (budgets not loosened, tracked in dedicated issues):**
    - **`edit_during_playback` (#369):** fails `audio_gaps == 0` with `10 / 10` silence gaps (>= 20 ms via `beep-probe 960`) across 10 live split/undo edits (`speaker_clock_jitter: 0`). `apps/player/film.blood` (`Film.edit`) tears down decoder lanes and re-cues audio on contiguous clip split/undo.
    - **`playback_120hz` (#375):** with `--film 4` (1 base 1080p60 track + 3 overlay tracks), median CPU+submit is reproducibly `2.178 ms` (`[2.145–2.210]`, 3.0% spread, budget `<= 1.5 ms`) and cut transitions spiked to `9.4–12.5 ms` (`1` missed cut in run 2, budget `== 0`).
