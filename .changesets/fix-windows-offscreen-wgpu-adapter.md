---
bump: patch
---

Fixed Windows x64 offscreen wgpu rendering and export (`zonda export --mp4` / `--png`, live canvas, and previews) by moving WebGPU async callbacks to C ABI shims for by-value `WGPUStringView` parameters and adding backend-agnostic adapter fallback on Windows 11 hardware and WARP/headless systems.
