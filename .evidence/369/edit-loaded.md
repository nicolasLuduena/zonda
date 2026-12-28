# Zonda Release Performance Benchmark Report — **FAIL**

- **Timestamp (UTC):** `2026-12-28T06:08:00Z`
- **Git commit:** `52f8484f0bff6d076e42bd5c98280eaca0b553cb` (dirty: `False`)
- **Repeats per benchmark:** `6`
- **Host load (1m avg at start / end):** `5.74` / `11.21`
- **Baseline status:** `compared` (`tools/measure/baselines/x86-64-amd-ryzen-9-7940hs-w-rad-amd-radeon-rx-7700s-radv-c7c20606.json`)

## Hardware

- **Hardware ID:** `x86-64-amd-ryzen-9-7940hs-w-rad-amd-radeon-rx-7700s-radv-c7c20606`
- **CPU:** AMD Ryzen 9 7940HS w/ Radeon 780M Graphics (16 logical cores)
- **RAM:** 27.2 GB
- **Primary GPU:** AMD Radeon RX 7700S (RADV NAVI33) (`radv`, `PHYSICAL_DEVICE_TYPE_DISCRETE_GPU`, emulated: `False`)
- **OS / Kernel:** Linux 7.3.10-6-omarchy (x86_64)
- **Compositor:** sway version 1.12

## Summary

| Benchmark | Budget | Measured (median [min–max, spread]) | Baseline | Delta | Verdict |
|---|---|---|---|---:|---|
| **Edit during playback** (`edit_during_playback`) | frame < 8.33 ms (max), no audio gap | `max_ms`: 35.245 ms [11.217–162.26, spread 428.6%]<br>`audio_gaps`: 0 (runs: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0]) | `max_ms`: 7.452 ms<br>`audio_gaps`: 10.0 count | `max_ms`: +373.0% | **FAIL (budget)** |

## Unmet Budgets (Not Loosened)

Per issue #248, budgets are never loosened to pass. Any unmet budget below requires its own tracking issue:

- `edit_during_playback`: max_ms=35.245 ms violates budget (< 8.33 ms)

## Regressions (>15% Worse Than Same-Hardware Baseline)

- `edit_during_playback`: max_ms=35.245 ms is +372.96% worse than baseline 7.452 ms (limit +15%)

## Repeatability

Adjacent runs diverged by >15% on the following metrics (check host load):

- `edit_during_playback.median_ms`: runs=[1.315, 1.864, 8.898, 5.981, 5.037, 5.507] (spread 143.84%)
- `edit_during_playback.p99_ms`: runs=[8.014, 18.513, 125.735, 28.751, 19.91, 20.37] (spread 584.51%)
- `edit_during_playback.max_ms`: runs=[11.217, 30.37, 162.26, 72.41, 39.099, 31.392] (spread 428.55%)
- `edit_during_playback.edit_frame_max_ms`: runs=[6.31, 30.37, 162.26, 72.41, 39.099, 22.316] (spread 448.98%)
