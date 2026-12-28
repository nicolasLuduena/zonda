# Zonda Release Performance Benchmark Report — **PASS**

- **Timestamp (UTC):** `2026-12-28T06:05:11Z`
- **Git commit:** `d7b757fb2d3a069446d50bbe93e4236af229b3de` (dirty: `True`)
- **Repeats per benchmark:** `3`
- **Host load (1m avg at start / end):** `6.66` / `7.40`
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
| **Audio and video sync across start, seek, cut and undo** (`av_sync`) | at most 4 ms off (worst run), 0 wrong pictures | `max_abs_ms`: 0.52 ms [0.519–0.552, spread 6.3%]<br>`wrong_pictures`: 0 (runs: [0.0, 0.0, 0.0]) | `max_abs_ms`: 0.518 ms<br>`wrong_pictures`: 0.0 count | `max_abs_ms`: +0.4% | **PASS** |

## Repeatability

All consecutive repeated runs agreed within 15%.
