# Zonda Phase 0 Technical Spike (P0-1): 120Hz Viewport Findings

**Status:** Verified (Go)  
**Date:** 2026-12-15  
**Host Environment:** Linux (Arch / Hyprland Wayland), AMD Radeon 780M Graphics (RADV PHOENIX, Vulkan 1.4.363, Mesa 26.3.1), FFmpeg n9.1 (`libavcodec 63.24.100`, `libavformat 63.16.100`, `libswscale 10.5.100`), `rustc 1.99.1`

---

## 1. Pinned `anomalyco/rune` Revision, Toolchain, and Cargo Dependencies

- **Pinned `anomalyco/rune` rev:** `547d36fb660b41e4d3e3dddfcc7e88f242d079e7`
- **Required Rust toolchain:** `1.99.1` (pinned via `rust-toolchain.toml`). Compiling `rune` at this rev with `rustc 1.96.0` fails with `E0658: use of unstable library feature result_option_map_or_default` in `crates/rune/src/runtime/scroll/drag_edge.rs:375`.
- **Direct dependencies (`spikes/viewport-120hz/Cargo.toml`):**
  - `rune = { git = "https://github.com/anomalyco/rune", rev = "547d36fb660b41e4d3e3dddfcc7e88f242d079e7", features = ["tooling"] }`
  - `wgpu = { version = "~30.0.1", default-features = false }`
  - `bytemuck = { version = "1.25", features = ["derive"] }`
  - `ffmpeg-next = "9.1.0"`
- **Required `[patch.crates-io]` block (5 crates, all pinned to the exact same rev):**
  ```toml
  [patch.crates-io]
  wgpu = { git = "https://github.com/anomalyco/rune", rev = "547d36fb660b41e4d3e3dddfcc7e88f242d079e7" }
  wgpu-hal = { git = "https://github.com/anomalyco/rune", rev = "547d36fb660b41e4d3e3dddfcc7e88f242d079e7" }
  naga = { git = "https://github.com/anomalyco/rune", rev = "547d36fb660b41e4d3e3dddfcc7e88f242d079e7" }
  winit = { git = "https://github.com/anomalyco/rune", rev = "547d36fb660b41e4d3e3dddfcc7e88f242d079e7" }
  parley_engine = { git = "https://github.com/anomalyco/rune", rev = "547d36fb660b41e4d3e3dddfcc7e88f242d079e7" }
  ```
  > **Gotcha:** Rune's top-level `README.md` currently lists 4 patched crates (omitting `wgpu`), whereas Rune's root `Cargo.toml` patches all 5 (`wgpu` included). Mirroring all 5 produced zero unused-patch warnings and ensured `wgpu` in `compositor.rs` resolves to the exact same crate instance as `rune::wgpu`.

---

## 2. Rune Compositing API & Gotchas Discovered

### Chosen Integration Path: `Compositor<S>` + `El::effect` + `Renderer::draw_with`
- **Layout reservation:** `rune::effect(VIEWPORT_SLOT)` reserves a layout box in Rune's Taffy tree. Because it participates in normal painter order, Rune UI overlays (HUD badges, timecode pills) placed as later siblings inside `.clip_rounded(8.0)` render cleanly **on top** of the custom `wgpu` video pass.
- **Custom GPU pass:** `App::compositor(ViewportCompositor)` intercepts frame rendering via `Compositor::render(&mut self, f: &mut Frame<'_, UiState>)`:
  1. Tracks `f.device_key()` (recreating GPU resources on device change) and drops all GPU handles in `Compositor::release_gpu(&mut self)` (critical for D3D12 device-lost recovery).
  2. Non-blockingly polls `FrameHandoff::try_take_newer(uploaded_seq)` and uploads planar `R8Unorm` Y/U/V textures via `f.queue.write_texture(...)` **only when a new decoded frame sequence arrives** (zero uploads on repeated 120Hz UI ticks between 60fps video frames).
  3. Calls `f.prepare_ui()` followed by `f.ui.draw_with(f.encoder, f.target, clear, &mut |pass, site| { ... })` and delegates to Rune-free `VideoViewportGpu::render_into_pass(device, queue, pass, &params)`.
- **Strict Layer Isolation Verified:** `compositor.rs` (pure `wgpu` + `bytemuck`), `decode.rs` (pure `ffmpeg-next`), `handoff.rs` (pure `std`), and `test_video.rs` contain **zero `rune` imports**. Only `ui.rs` imports `rune` and converts `EffectSite` -> `ViewportDrawParams` and `rune::Waker` -> opaque `Box<dyn Fn() + Send + Sync>`.

### Alternative Rune Video/Shader APIs Evaluated
| Rune API | Best Use Case | Why Not Primary for Zonda Viewport |
| --- | --- | --- |
| **`Compositor<S>` + `El::effect` + `draw_with`** | **NLE main viewport (`zonda-render`)** | **Chosen.** Direct `wgpu::RenderPass`, planar YUV420P->BT.709 WGSL, GPU color/LUT/scopes/overlays, zero Rune leakage into render engine, works in headless mode. |
| `Pixels` (`from_shared` / `set_shared`) | Filmstrip thumbnails, waveforms, static stills | Goes through Rune's RGBA8 image atlas (2.67× more upload bandwidth than YUV420P, CPU colorspace conversion, no custom shader pipeline). |
| `NativeSurface` + `Frame::surface_texture` | Future zero-copy HW decode import (`dmabuf` / `IOSurface` / D3D shared texture) | Requires `rune/media` feature and couples the producer to `rune::NativeSurface`. Strong Phase 2+ optimization candidate to feed HW textures into `zonda-render`. |
| `El::shader` (`ElementShader`) | Per-element UI visual effects | Isolates a single element's rendered subtree to `Rgba16Float`; not a multi-texture video compositor. |

### Key Gotchas Found
1. **Isolated layer coordinates (`EffectSite`):** When an `El::effect` sits inside `.clip_rounded(r)` or an opacity layer, Rune draws it into an isolated layer whose `site.origin`, `site.size`, and `site.format` (`Rgba16Float` or `Bgra8Unorm`) can differ from `Frame::size` / `Frame::format`. Pipelines must be cached per `site.format`, coordinates must subtract `site.origin`, and `site.scissor` must be applied via `pass.set_scissor_rect`.
2. **Color-space blending (`site.srgb_blend`):** Rune defaults to premultiplied sRGB blending (`srgb_blend = true`). The viewport shader must output sRGB-encoded premultiplied RGB when `srgb_blend` is true and linear premultiplied RGB when false (`*Srgb` target).
3. **Zero-rebuild 120Hz HUD updates:** Updating telemetry/timecode/playhead/springs via `Live<T>` / `LiveText` and calling `tx.live_only()` in `poll` (returning `false`) keeps `view()` and Taffy layout completely out of the 120Hz hot path.
4. **Release/perf headless flags:** Rune strips CLI headless flags (`--snap`, `--tree`, `--script`) from non-debug builds unless `features = ["tooling"]` is explicitly enabled on `rune`.
5. **Uniforms vs `IMMEDIATES`:** Using a standard `wgpu::Buffer` uniform works across all adapters without requiring optional `wgpu::Features::IMMEDIATES`. For multi-viewport layouts (e.g. Source + Program monitors), `zonda-render` should use dynamic uniform buffer offsets (`has_dynamic_offset: true`) or `IMMEDIATES` when supported.
6. **Small API details:** `rune::Waker` is `Arc<dyn Fn() + Send + Sync>` (invoked as `waker()`, not `waker.wake()`), and directional padding uses `.px(x).py(y)` rather than `.padding_xy(x, y)`.

---

## 3. FFmpeg Decode Approach & Build Trade-Offs

### Chosen Approach: In-Process `ffmpeg-next = "9.1.0"` + Planar YUV420P Recycled Triple-Buffer
- **Why chosen:** Compiled cleanly on the first try against Arch Linux's system FFmpeg n9.1 (`libavcodec 63`, `libclang 23.1`) in 17.4s.
- **Zero-`swscale` fast path:** `AVFrame` Y/U/V planes (`Pixel::YUV420P`) are copied directly into 3 pre-allocated recycled `VideoFrame` buffers (zero steady-state heap allocations; 3.11 MiB/frame at 1080p vs 8.29 MiB/frame for RGBA8). Non-YUV420P streams fall back automatically to `swscale::Context` -> `YUV420P`.
- **Coalesced transport mailbox:** Scrubbing at 120Hz overwrites a single `pending_seek: Option<f64>` slot so the decode worker jumps directly to the newest scrub target via `ictx.seek` + `decoder.flush()` + forward decode to target PTS without draining stale seek queues.

### Trade-Off Comparison: `ffmpeg-next` vs `ffmpeg` CLI Pipe
| Dimension | `ffmpeg-next 9.1` (Chosen) | `ffmpeg` CLI Rawvideo Pipe |
| --- | --- | --- |
| **Measured 1080p H.264 decode speed** | **~1,272 fps** (multi-threaded planar YUV420P, no `swscale`) | **~323 fps** (pipe to `/dev/null`, RGBA8 conversion included: 300 frames in 0.929s) |
| **Scrub / seek latency** | Low (in-process `avformat_seek_file` + flush) | High (~30–80 ms process kill + respawn per seek) |
| **Metadata & exact PTS** | Direct from `AVStream` / `AVFrame` | Requires extra `ffprobe` invocation |
| **Hardware decode path** | Direct path to VA-API / VideoToolbox / D3D11VA (`AVHWFramesContext`) | Always copies frames across OS pipe |
| **Build / packaging friction** | Requires `libclang`, `pkg-config`, and FFmpeg C headers matching `ffmpeg-next` major version (e.g., FFmpeg 9.x -> `ffmpeg-next 9.x`, Ubuntu LTS FFmpeg 6/7 needs matching version or bundled `ffmpeg-src`/vcpkg) | Zero C/bindgen build deps; works with any system `ffmpeg` binary; process-isolated |

**Recommendation for Zonda:** Keep `ffmpeg-next` (or a thin custom `zonda-media` C shim) behind a trait/module boundary for real-time NLE playback & scrubbing, and plan a pinned/bundled FFmpeg SDK (e.g. `ffmpeg-src` or prebuilt CI artifacts per OS) before supporting Linux distros/macOS/Windows with mismatched system FFmpeg versions.

---

## 4. Measured 120Hz UI Frame-Time & Decode Throughput Results

Measured with `--profile perf` (`opt-level = 3`) on **AMD Radeon 780M Graphics (RADV PHOENIX, Vulkan)** against the deterministic 5-second `1920x1080 @ 60fps` H.264 `testsrc2` clip (`600` frames = 5s @ 120Hz target = `8.333 ms` frame budget, after 10 warmup frames):

```sh
cd spikes/viewport-120hz
cargo build --profile perf
./target/perf/viewport-120hz --bench --bench-frames 600
```

| Metric | Scenario A: Paced 60fps 1080p Decode + 120Hz UI | Scenario B: Unpaced Saturated 1080p Decode + 120Hz UI |
| --- | --- | --- |
| **UI frames rendered** | 600 | 600 |
| **GPU YUV420P uploads (3.11 MiB ea)** | 299 (0 redundant uploads) | 600 (every 120Hz tick) |
| **UI pacing `dt` (p50 / p95 / p99 / max)** | **8.333 / 8.333 / 8.333 / 8.333 ms** | **8.333 / 8.333 / 8.763 / 10.312 ms** |
| **Effective UI refresh rate** | **120.2 Hz** | **120.2 Hz** |
| **UI + Compositor CPU + Submit (p50 / p95 / p99)** | **1.214 / 1.635 / 1.834 ms** | **3.997 / 5.636 / 7.163 ms** |
| **Headroom vs 8.333 ms budget (at p95)** | **5.10×** | **1.48×** |
| **GPU YUV420P `write_texture` (p95)** | **0.837 ms** | **2.228 ms** |
| **FFmpeg decode throughput** | **59.9 fps** (299 decoded, 1 overwritten) | **1,271.8 fps** (6,353 decoded, 5,807 overwritten latest-wins) |

> **Methodology caveat:** `--bench` exercises the real Vulkan GPU device, `Renderer`, `Compositor`, `queue.write_texture`, WGSL shader execution, and `queue.submit` into a real `Offscreen` target, isolating CPU/GPU frame budget cleanly. Windowed presentation (`vkQueuePresentKHR`) additionally depends on the compositor's swapchain `PresentMode` (FIFO VSync vs Mailbox/AutoNoVsync) and display refresh rate.

---

## 5. Headless PNG, Element Tree & Scripted Interaction Verification

Verified with Rune's built-in headless CLI (`--snap`, `--tree`, `--script`, `--fps 120`, `--at`, `--scale 2`):

```sh
cd spikes/viewport-120hz
./target/perf/viewport-120hz \
  --snap /tmp/zonda-p0-1-headless.png \
  --tree /tmp/zonda-p0-1-tree.json \
  --fps 120 --at 0.5 --scale 2
```

- **Headless 120fps render metrics (`--at 0.5`, 61 frames):**
  - GPU init `47.5 ms`, first frame `16.83 ms`, steady frame CPU `p50 = 0.310 ms`, `p95 = 0.842 ms`, `p99 = 1.349 ms`, **0 of 60 frames over the 8.33 ms budget** (220 instances, 34 layout nodes, 201 glyphs).
- **Visual inspection of `/tmp/zonda-p0-1-headless.png` (2240×1480 @ 2×, 476 KB):**
  - Confirmed real FFmpeg-decoded `testsrc2` frame #0075 (`00:00:01.250`) with accurate BT.709 color bars.
  - Confirmed GPU-composited 90% action-safe (solid cyan), 80% title-safe (dashed amber), center crosshair, animated green tracking reticle, and bottom blue playhead bar.
  - Confirmed Rune UI HUD badges (`FFMPEG YUV420P | FRAME #0075`, `PAUSED`) composited cleanly on top of the custom `wgpu` slot, alongside header telemetry, 120Hz spring probe pill, and bottom transport/scrub bar.
- **Structured tree & scripted interaction (`--script`):**
  - `warnings: []` in both initial and scripted JSON trees.
  - Scripted taps on `spring-probe-pill` and `btn-safe-zones` verified spring width expansion (`212.0 -> 268.0 pt`, `x: 892.0 -> 836.1`) and label toggle (`Guides: On -> Guides: Off`) across 79 frames at 120fps with **0 frames over budget**.

---

## 6. Concrete Recommendations

### For `zonda-render`
1. **Keep `zonda-render` 100% Rune-free:** Depend only on `wgpu` (matching Rune's pinned version), `bytemuck`, and Zonda's pure frame/scene types. Accept a plain `ViewportDrawParams` struct and `&mut wgpu::RenderPass<'_>` from `zonda-ui`.
2. **Default to planar YUV upload + WGSL colorspace conversion:** Keep `R8Unorm` YUV420P (and later `NV12` / `P010` for 10-bit / HW decode) on the GPU with BT.709/BT.2020 shaders rather than CPU `swscale` to RGBA8.
3. **Support multi-viewport & isolated layers from day one:** Cache `wgpu::RenderPipeline` per `TextureFormat`, respect `origin`/`scissor`/`srgb_blend`, and use dynamic uniform offsets (or `IMMEDIATES`) so Source + Program + Scopes viewports can share one compositor cleanly.
4. **Add off-thread GPU upload (`Frame::gpu_handle`) in Phase 1+ for 4K/multi-stream:** While 1080p YUV420P upload took only `0.84 ms` p95 on the frame thread, 4K60/multi-cam streams will benefit from staging uploads on a worker thread via Rune's `GpuHandle::with(|device, queue| ...)` ahead of `Compositor::render`.

### For `zonda-ui`
1. **Isolate all `rune` imports inside `zonda-ui`:** Bridge `Frame`/`EffectSite` to `zonda-render` and inject `rune::Waker` as an opaque callback into `zonda-media`/`zonda-engine`.
2. **Use `Live<T>` + `LiveText` + `tx.live_only()` for all 120Hz playback telemetry:** Timecodes, playhead needles, VU meters, and spring probes must never trigger `view()` rebuilds during playback.
3. **Respect `Compositor::animating()` and `release_gpu()`:** Return `false` from `animating()` when paused and settled so Rune's idle/trim tiers work and the editor consumes zero GPU at rest; drop all `zonda-render` GPU handles in `release_gpu()`.
4. **Enable `rune/tooling` in dev and CI verification profiles:** Run scripted headless `--snap` + `--tree` regressions (`warnings == []`, zero over-budget frames) on every UI PR.

### For the Repo-Local Rune Skill
1. **Pinning checklist:** Document the exact 3-part lockstep requirement whenever bumping `anomalyco/rune`: (a) `rust-toolchain.toml` channel matching Rune's own `rust-toolchain.toml` (`1.99.1`), (b) `rune` git rev, and (c) **all** `[patch.crates-io]` entries from Rune's root `Cargo.toml` (not `README.md`), verified with zero `Patch ... was not used` Cargo warnings.
2. **Compositor slot rules:** Document `EffectSite::{origin, size, format, scissor, srgb_blend}`, per-format pipeline caching, `DeviceKey` change detection, and `release_gpu()`.
3. **API cheatsheet pitfalls:** Note `rune::Waker` is `Arc<dyn Fn() + Send + Sync>` (call `waker()`), directional padding is `.px()`/`.py()`, `AppSpec::without_init` + `App::new_with` avoids global statics, and `features = ["tooling"]` is needed for `--snap`/`--tree` in release/perf builds.
4. **Headless visual + tree verification loop:** Standardize running `--snap` + `--tree` + `--script` at `--fps 120` and checking both the rendered PNG and `warnings == []` in the JSON output.
