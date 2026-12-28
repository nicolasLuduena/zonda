# Zonda Release Performance Benchmark Report — **PASS**

- **Timestamp (UTC):** `2026-12-28T06:04:39Z`
- **Git commit:** `d7b757fb2d3a069446d50bbe93e4236af229b3de` (dirty: `True`)
- **Repeats per benchmark:** `3`
- **Host load (1m avg at start / end):** `4.55` / `5.67`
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
| **Edit during playback** (`edit_during_playback`) | frame < 8.33 ms (max), no audio gap | `max_ms`: 4.979 ms [3.244–8.643, spread 108.4%]<br>`audio_gaps`: 0 (runs: [0.0, 0.0, 0.0]) | `max_ms`: 7.452 ms<br>`audio_gaps`: 10.0 count | `max_ms`: -33.2% | **PASS** |

## Repeatability

Adjacent runs diverged by >15% on the following metrics (check host load):

- `edit_during_playback.p99_ms`: runs=[2.777, 2.799, 6.123] (spread 119.54%)
- `edit_during_playback.max_ms`: runs=[3.244, 4.979, 8.643] (spread 108.44%)
- `edit_during_playback.edit_frame_max_ms`: runs=[3.244, 4.979, 8.643] (spread 108.44%)
