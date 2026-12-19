---
name: rune
description: >-
  Zonda's `anomalyco/rune` UI guide: 3-part lockstep pinning (5 first-use
  `[patch.crates-io]` overrides), ADR-0001 isolation, `Compositor<S>` +
  `El::effect` + `draw_with` rules, zero-rebuild 120Hz `Live<T>` telemetry,
  API pitfalls, and `ci` vs. `local` headless verification tiers. Use when
  implementing or reviewing `zonda-ui` (`U1`–`U5`), bumping `rune`, wiring
  `zonda-render` viewports, or running `--snap`/`--tree`/`--script` checks.
---

# Zonda Rune Guide (`anomalyco/rune`)

Canonical engineering rules for using `anomalyco/rune` in Zonda, distilled from
[docs/spikes/p0-1-viewport-120hz.md](../../../docs/spikes/p0-1-viewport-120hz.md),
[docs/adr/0001-crate-dag-and-boundaries.md](../../../docs/adr/0001-crate-dag-and-boundaries.md),
and [docs/agents/verification.md](../../../docs/agents/verification.md).

For copy-ready `Compositor<S>` / WGSL / `Live<T>` / headless CLI snippets, see
[references/compositor-and-headless.md](./references/compositor-and-headless.md).

---

## 1. Three-Part Lockstep Pinning Checklist (and 5-Patch Table)

Cargo **does not** inherit `[patch.crates-io]` blocks from git dependencies.
Whenever adding or bumping `anomalyco/rune`, update **all three** items in lockstep:

1. **`rust-toolchain.toml` channel:** `1.99.1` — must match Rune's own
   `rust-toolchain.toml`. Earlier toolchains fail to build Rune (e.g., `rustc 1.96.0`
   fails with `E0658: use of unstable library feature result_option_map_or_default`
   in `crates/rune/src/runtime/scroll/drag_edge.rs:375`).
2. **`rune` git revision:** `547d36fb660b41e4d3e3dddfcc7e88f242d079e7`
   (`git = "https://github.com/anomalyco/rune"`).
3. **All 5 `[patch.crates-io]` entries** from Rune's root `Cargo.toml` — **never**
   trust Rune's `README.md`, which lists only 4 crates and omits `wgpu`. Mirroring
   `wgpu` guarantees `zonda-render` and `rune::wgpu` compile against the exact same
   `wgpu` crate instance (`wgpu = { version = "~30.0.1", default-features = false }`).

### First-Use Landing Split (ADR-0001)

Never add speculative `[patch.crates-io]` entries before a workspace crate depends on
them. Land the 5 patches at first use so Cargo emits **zero** `Patch ... was not used`
warnings:

| Patched Crate | Target Git Rev | Lands In Slice | First Consumer Crate |
| --- | --- | --- | --- |
| `wgpu` | `547d36fb660b41e4d3e3dddfcc7e88f242d079e7` | **`A2`** | `zonda-render` |
| `wgpu-hal` | `547d36fb660b41e4d3e3dddfcc7e88f242d079e7` | **`A2`** | `zonda-render` |
| `naga` | `547d36fb660b41e4d3e3dddfcc7e88f242d079e7` | **`A2`** | `zonda-render` |
| `winit` | `547d36fb660b41e4d3e3dddfcc7e88f242d079e7` | **`U1`** | `zonda-ui` |
| `parley_engine` | `547d36fb660b41e4d3e3dddfcc7e88f242d079e7` | **`U1`** | `zonda-ui` |

Reference root `Cargo.toml` block once both `A2` and `U1` have landed:

```toml
[patch.crates-io]
# Landed in A2 (zonda-render):
wgpu = { git = "https://github.com/anomalyco/rune", rev = "547d36fb660b41e4d3e3dddfcc7e88f242d079e7" }
wgpu-hal = { git = "https://github.com/anomalyco/rune", rev = "547d36fb660b41e4d3e3dddfcc7e88f242d079e7" }
naga = { git = "https://github.com/anomalyco/rune", rev = "547d36fb660b41e4d3e3dddfcc7e88f242d079e7" }
# Landed in U1 (zonda-ui):
winit = { git = "https://github.com/anomalyco/rune", rev = "547d36fb660b41e4d3e3dddfcc7e88f242d079e7" }
parley_engine = { git = "https://github.com/anomalyco/rune", rev = "547d36fb660b41e4d3e3dddfcc7e88f242d079e7" }
```

**Bump verification check:** after any Rune bump, run `cargo check --workspace` and
confirm **zero** `warning: Patch ... was not used in the crate graph` lines and
`rustc --version` reports `1.99.1`.

---

## 2. Strict Rune Isolation (ADR-0001)

`anomalyco/rune` is strictly confined to **`zonda-ui` (L6)**. Enforced by Cargo
dependencies and `crates/zonda/tests/acceptance_workspace_architecture.rs`
(Cargo metadata dependency-graph checks plus source scans):

- **Never import `rune`** in `zonda-time`, `zonda-doc`, `zonda-engine`, `zonda-render`,
  `zonda-media`, `zonda-proto`, `zonda-plugin`, `zonda-acp`, or `zondad`.
- **Never import `zonda-engine`** in `zonda-ui`. All document edits flow through
  `zondad` as `proto::Command` / `proto::Transaction`; `zonda-ui` holds only a
  read-only `zonda-doc` mirror synchronized over WebSocket diffs (ADR-0001, ADR-0002).
  Route all user-facing UI strings through Fluent (`.ftl`) catalogs (no hardcoded
  display copy; `docs/agents/verification.md`).
- **Bridge to `zonda-render` with plain structs:** convert `EffectSite` inside
  `zonda-ui` into a plain-data struct (e.g., `ViewportDrawParams`) and pass
  `&wgpu::Device`, `&wgpu::Queue`, and `&mut wgpu::RenderPass<'_>` directly into
  `zonda-render`.
- **Bridge to `zonda-media` (and background workers) with opaque callbacks:** wrap
  `rune::Waker` inside `zonda-ui` as `Box<dyn Fn() + Send + Sync>` (e.g.,
  `Box::new(move || waker())`) so decode/handoff layers stay 100% Rune-free.

---

## 3. `Compositor<S>` + `El::effect` + `Renderer::draw_with` Rules

Use **`Compositor<S>` + `El::effect` + `Renderer::draw_with`** as the primary
viewport integration path for `zonda-render`:

| Rune API | Use in Zonda | Avoid For |
| --- | --- | --- |
| **`Compositor<S>` + `El::effect` + `draw_with`** | Main NLE/canvas viewports (`zonda-render` planar YUV420P -> BT.709 WGSL, LUTs, guides, scopes) | — |
| `Pixels` (`from_shared` / `set_shared`) | Filmstrip thumbnails, waveforms, static stills | Main video viewport (RGBA8 atlas = 2.67× upload bandwidth, CPU colorspace conversion, no custom shader) |
| `NativeSurface` + `Frame::surface_texture` | Phase 2+ zero-copy HW decode (`dmabuf` / `IOSurface` / D3D shared texture) | Phase 1 core (`rune/media` coupling) |
| `El::shader` (`ElementShader`) | Per-element UI visual effects | Multi-texture video compositor |

### Mandatory Compositor & `EffectSite` Rules

Reserve the viewport box in `view()` with `rune::effect(SLOT_MARK)`. Because it
participates in normal painter order, Rune HUD overlays placed as later siblings
(including inside `.clip_rounded(r)`) paint cleanly **on top** of the custom `wgpu`
pass. Inside `Compositor<S>`:

1. **Cache `wgpu::RenderPipeline` per `EffectSite::format`:** when `El::effect` sits
   inside `.clip_rounded(r)` or an opacity layer, Rune renders into an isolated layer
   whose `site.format` (`Rgba16Float`, `Bgra8Unorm`, `*Srgb`, etc.) can differ from
   `Frame::format`. Maintain a `HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>`.
2. **Subtract `site.origin` and use `site.size`:** isolated layers have non-zero
   `site.origin` and smaller `site.size` than `Frame::size`. Compute slot vertices in
   pass-local pixels as `site.instance.rect.xy - site.origin` and normalize NDC
   against `site.size`.
3. **Apply `site.scissor`:** clamp `site.scissor` (`[x, y, w, h]`) to `site.size`,
   skip drawing if clamped `w == 0 || h == 0`, and call `pass.set_scissor_rect(...)`
   so rounded clips, scroll viewports, and dirty rects are honored.
4. **Respect `site.srgb_blend` and `site.opacity`:** Rune defaults to premultiplied
   sRGB blending (`site.srgb_blend == true`). Configure the pipeline with
   `wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING` and output:
   - `site.srgb_blend == true`: premultiplied **sRGB** RGB (`vec4(rgb_srgb * a, a)`)
   - `site.srgb_blend == false` (`*Srgb` target): premultiplied **linear** RGB
     (`vec4(srgb_to_linear(rgb_srgb) * a, a)`)
5. **Handle `DeviceKey` recreation and `Compositor::release_gpu()`:** check
   `self.device_key != Some(f.device_key())` at the start of `render()` and rebuild
   all GPU resources on mismatch. In `release_gpu(&mut self)`, drop every
   `zonda-render` GPU handle and clear `self.device_key = None` (required for D3D12
   device-lost recovery).
6. **Return `false` from `Compositor::animating()` when idle:** only return `true`
   while playback, scrubbing, or GPU overlay animation is active so Rune's idle/trim
   tiers engage and Zonda consumes zero GPU at rest.
7. **Use dynamic uniform buffer offsets instead of mandatory `wgpu::Features::IMMEDIATES`:**
   do not require optional `wgpu::Features::IMMEDIATES`. Use a standard uniform
   `wgpu::Buffer` with `has_dynamic_offset: true` so multi-viewport layouts (Source +
   Program + Scopes) work across all Vulkan/Metal/D3D12/lavapipe adapters (only opt
   into `IMMEDIATES` as an optional fast path when the adapter supports it).
8. **Upload only on new frames and prepare UI first:** upload planar `R8Unorm` Y/U/V
   textures via `f.queue.write_texture(...)` only when the decoded frame sequence
   advances (zero redundant uploads on repeated 120Hz UI ticks), then call
   `f.prepare_ui()` before `f.ui.draw_with(f.encoder, f.target, clear, &mut |pass, site| ...)`.
   For Phase 1+ 4K/multi-stream workloads, stage uploads off-thread via
   `Frame::gpu_handle` (`GpuHandle::with(|device, queue| ...)`).

---

## 4. Zero-Rebuild 120Hz Telemetry

Playback telemetry must **never** trigger `view()` rebuilds or Taffy layout passes on
the 120Hz hot path:

- Store high-frequency values in `Live<T>` (playhead offsets, scrub bar fill widths,
  VU meter heights, spring angles/positions via `.smooth(Spring::new(...))`) and
  `LiveText` (timecodes, frame badges, HUD telemetry).
- Bind them in `view()` with `.live_text(&s.live_...)`, `.live_offset(...)`,
  `.live_width(...)`, `.live_rotation(...)`, etc.
- Give `LiveText` elements explicit bounds + `.truncate()` + tabular numerals
  (`TextStyle::new(size, weight).features("'tnum' 1")`) so text updates stay
  fixed-width without triggering overflow warnings.
- Update handles inside `AppSpec::poll` (`fn poll(s: &mut S, t: f64, tx: &mut Tx) -> bool`),
  then call **`tx.live_only()`** and **return `false`**.
- Throttle secondary HUD string formatting (e.g., ~120 ms interval, bypassed when
  `rune::is_headless()` so snapshots capture populated telemetry immediately).

---

## 5. Rune API Pitfalls Cheatsheet

| Pitfall / Mistake | Correct Pinned Rune API |
| --- | --- |
| Calling `waker.wake()` | `rune::Waker` is `Arc<dyn Fn() + Send + Sync>` — invoke it directly as **`waker()`** |
| Calling `.padding_xy(x, y)` | Directional padding uses **`.px(x).py(y)`** |
| Global statics / `App::new` with zero-arg init | Use **`AppSpec::without_init(title, size, view)` + `App::new_with(spec, move \|\| ...)`** to inject state/config without global statics |
| Missing `--snap` / `--tree` / `--script` in `--release` or `--profile perf` | Enable **`features = ["tooling"]`** on `rune` (otherwise Rune strips headless CLI flags from non-debug builds) |
| Parsing `std::env::args()` directly for app flags | Read custom app flags via **`rune::extra_args()`** so Rune's own CLI flags do not collide |
| Non-deterministic initial state in headless `--snap` | Branch on **`rune::is_headless()`** (e.g., pause at a deterministic timestamp, flush HUD text) |
| Expecting `wgpu` v24–v29 descriptor fields | Pinned `wgpu ~30.0.1` uses `PipelineLayoutDescriptor { bind_group_layouts: &[Some(&bgl)], immediate_size: 0, .. }`, `TexelCopyTextureInfo`, and `TexelCopyBufferLayout` |

---

## 6. Headless Verification Tiers (`docs/agents/verification.md`)

Always run Rune's built-in headless CLI (`--snap`, `--tree`, `--script`, `--fps 120`,
`--at`, `--scale 2`) with `features = ["tooling"]` enabled and inspect **both** the
rendered PNG and the structured JSON tree.

Respect the strict tier split defined in `docs/agents/verification.md`:

| Tier | Suite | GPU Backend | Required Assertions | Frame-Budget Gate (`8.33 ms`) |
| --- | --- | --- | --- | --- |
| **`ci`** | `ui-headless-ci` | Software Vulkan (`lavapipe` / `llvmpipe`) | `warnings == []`, structured element tree invariants (keys, layout, `--script` state transitions), snapshot goldens | **No** — software rasterizers must not gate on 8.33 ms |
| **`local`** | `ui-headless-smoke` | Reference GPU hardware (e.g., AMD Radeon 780M / RADV per P0-1) | All `ci` assertions (`warnings == []`, element tree invariants, snapshot goldens) | **Yes — `0` frames over `8.33 ms`** at `--fps 120` |

### Render Parity Tolerances (`docs/agents/verification.md`)

- **Same-process, same-format headless renders** (e.g., offscreen PNG export vs.
  golden): **exact** pixel equality.
- **Cross-format or cross-process comparisons** (e.g., live `zonda-ui` isolated
  `Rgba16Float` / `srgb_blend` viewport layer vs. offscreen `Bgra8Unorm` / PNG
  export, or across Vulkan adapters): **max per-channel Δ ≤ 2/255** or **PSNR ≥ 45 dB**.
- **Lossy codecs** (H.264 MP4, JPG, WebP): decoded frame comparison within explicit
  codec-appropriate tolerances.
