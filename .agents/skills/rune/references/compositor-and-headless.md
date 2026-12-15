# Rune Compositor, Live Telemetry & Headless Verification Reference

Verified patterns from Zonda's P0-1 spike (`docs/spikes/p0-1-viewport-120hz.md`) against
`anomalyco/rune` rev `547d36fb660b41e4d3e3dddfcc7e88f242d079e7` and `rustc 1.99.1`.

---

## 1. Strict Boundary: `zonda-ui` -> `zonda-render` & `zonda-media`

Only `zonda-ui` imports `rune`. Lower crates receive plain data and opaque closures.

### Plain Draw Struct (lives in `zonda-render`, zero `rune` imports)

```rust
#[derive(Clone, Copy, Debug)]
pub struct ViewportDrawParams {
    /// Slot rectangle in target device pixels: `[x, y, width, height]`.
    pub rect: [f32; 4],
    /// Render-pass target origin offset in device pixels (non-zero inside isolated layers).
    pub origin: [f32; 2],
    /// Render-pass target dimensions in device pixels.
    pub target_size: [u32; 2],
    /// Clip scissor in target device pixels: `[x, y, width, height]`.
    pub scissor: [u32; 4],
    /// Render-pass color attachment format.
    pub format: wgpu::TextureFormat,
    /// True when host blends premultiplied sRGB directly (Rune default).
    pub srgb_blend: bool,
    /// Overall slot opacity `[0.0, 1.0]`.
    pub opacity: f32,
}
```

### `Compositor<S>` Bridge (lives in `zonda-ui`)

```rust
use rune::compose::{Compositor, DeviceKey, Frame};

const VIEWPORT_SLOT: u32 = 1;

impl Compositor<UiState> for ViewportCompositor {
    fn render(&mut self, f: &mut Frame<'_, UiState>) {
        // 1. Recreate GPU resources whenever Rune's device changes.
        if self.device_key != Some(f.device_key()) {
            self.device_key = Some(f.device_key());
            self.gpu = Some(ViewportGpu::new(f.device));
        }
        let Some(gpu) = self.gpu.as_mut() else {
            return f.draw_ui();
        };

        // 2. Upload planar R8Unorm Y/U/V textures only when a newer frame seq arrived.
        gpu.upload_if_needed(f.device, f.queue, &f.rt.state.handoff);

        // 3. Prepare UI geometry, then draw custom wgpu passes inside EffectSite callbacks.
        let (device, queue, clear) = (f.device, f.queue, f.rt.clear_color());
        f.prepare_ui();
        f.ui.draw_with(f.encoder, f.target, clear, &mut |pass, site| {
            if site.mark != VIEWPORT_SLOT {
                return;
            }
            let params = ViewportDrawParams {
                rect: site.instance.rect,
                origin: site.origin,
                target_size: site.size,
                scissor: site.scissor,
                format: site.format,
                srgb_blend: site.srgb_blend,
                opacity: site.opacity,
            };
            gpu.render_into_pass(device, queue, pass, &params);
        });
    }

    fn release_gpu(&mut self) {
        // Required for device-lost recovery (e.g., D3D12).
        self.gpu = None;
        self.device_key = None;
    }

    fn animating(&self) -> bool {
        // Return `false` when paused and settled so Rune's idle/trim tiers work.
        self.is_playing_or_animating
    }
}
```

### Opaque `Waker` Injection (lives in `zonda-ui`)

```rust
fn setup(s: &mut UiState, waker: rune::Waker) {
    // `rune::Waker` is `Arc<dyn Fn() + Send + Sync>`; invoke `waker()`, not `waker.wake()`.
    s.handoff.set_waker(Box::new(move || waker()));
}
```

---

## 2. Isolated Layer Math, `srgb_blend`, Scissor & Dynamic Uniforms (`zonda-render`)

### Coordinate Subtraction & Scissor Clamping

```rust
// Pass-local slot rect (isolated layers like `.clip_rounded()` have non-zero origin):
let local_rect = [
    params.rect[0] - params.origin[0],
    params.rect[1] - params.origin[1],
    params.rect[2],
    params.rect[3],
];

// Clamp scissor to the current render-pass target dimensions (`site.size`):
let sx = params.scissor[0].min(params.target_size[0]);
let sy = params.scissor[1].min(params.target_size[1]);
let sw = params.scissor[2].min(params.target_size[0].saturating_sub(sx));
let sh = params.scissor[3].min(params.target_size[1].saturating_sub(sy));
if sw == 0 || sh == 0 {
    return;
}
pass.set_scissor_rect(sx, sy, sw, sh);
```

### Per-Format Pipeline Caching & Premultiplied Blending

Cache one `wgpu::RenderPipeline` per `wgpu::TextureFormat` (`HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>`)
using `wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING`:

```rust
targets: &[Some(wgpu::ColorTargetState {
    format: params.format,
    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
    write_mask: wgpu::ColorWrites::ALL,
})]
```

### Multi-Viewport Dynamic Uniform Offsets (No Mandatory `IMMEDIATES`)

When rendering multiple slots in a single frame (e.g., Source monitor + Program monitor +
Scopes), never overwrite offset `0` of a single uniform buffer across draws —
`queue.write_buffer` stages writes that execute before the submitted command buffer runs,
so the last write wins for every draw. Instead, allocate a multi-slot uniform buffer with
`has_dynamic_offset: true` where each draw writes to its own non-overlapping slot aligned
to `device.limits().min_uniform_buffer_offset_alignment`:

```rust
wgpu::BindGroupLayoutEntry {
    binding: 0,
    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
    ty: wgpu::BindingType::Buffer {
        ty: wgpu::BufferBindingType::Uniform,
        has_dynamic_offset: true,
        min_binding_size: wgpu::BufferSize::new(std::mem::size_of::<ViewportUniforms>() as u64),
    },
    count: None,
}
// For each slot `slot_idx` inside `draw_with`:
// let stride = align_up(size_of::<ViewportUniforms>(), min_uniform_buffer_offset_alignment);
// let offset = (slot_idx * stride) as u64;
// queue.write_buffer(&uniform_buffer, offset, bytemuck::bytes_of(&uniforms));
// pass.set_bind_group(0, &bind_group, &[offset as u32]);
```

### WGSL `srgb_blend` Premultiplied Output

```wgsl
fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

// `rgb_srgb` is sRGB-encoded RGB (e.g., from limited-range BT.709 YUV -> RGB).
// `u.srgb_blend > 0.5` means Rune's premultiplied sRGB path (`site.srgb_blend == true`).
let out_rgb = select(srgb_to_linear(rgb_srgb), rgb_srgb, u.srgb_blend > 0.5);
let alpha = clamp(u.opacity, 0.0, 1.0);
return vec4<f32>(out_rgb * alpha, alpha);
```

---

## 3. Zero-Rebuild 120Hz `poll` + `AppSpec::without_init`

```rust
fn poll(s: &mut UiState, t: f64, tx: &mut rune::Tx) -> bool {
    s.live_timecode.set(format_timecode(s.current_pts(), s.duration()));
    s.live_playhead_offset.set([s.playhead_px(), 0.0]);

    // Tell Rune only Live/LiveText values changed — skip `view()` and Taffy layout.
    tx.live_only();
    false
}

pub fn run_app(config: RunConfig) {
    let spec = rune::AppSpec {
        min_size: Some((860.0, 580.0)),
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(on_key),
        ..rune::AppSpec::without_init("Zonda", (1120.0, 740.0), view)
    };

    rune::App::new_with(spec, move || UiState::new(config.clone()))
        .compositor(ViewportCompositor::new())
        .run();
}
```

In `view()`, place the custom `effect(VIEWPORT_SLOT)` before HUD overlays inside a
`.clip_rounded(8.0)` container so Rune overlays paint on top in painter order, and
use `.px(x).py(y)` for directional padding.

---

## 4. Headless Verification CLI Loop (`--snap`, `--tree`, `--script`)

Ensure `rune` has `features = ["tooling"]` enabled so flags work in release/perf builds:

```sh
# 1. Capture 2x Retina snapshot + structured JSON element tree at 120fps
./target/perf/zonda-ui \
  --snap /tmp/zonda-headless.png \
  --tree /tmp/zonda-tree.json \
  --fps 120 --at 0.5 --scale 2

# 2. Verify zero warnings in tree output (both `ci` and `local` tiers)
jq -e '.warnings == []' /tmp/zonda-tree.json

# 3. Drive scripted interactions (e.g., click buttons, verify keys/state transitions)
./target/perf/zonda-ui \
  --script tests/scripts/smoke.json \
  --snap /tmp/zonda-after.png \
  --tree /tmp/zonda-after-tree.json \
  --fps 120 --scale 2
```

- **`ci` tier (`lavapipe`):** assert `warnings == []`, expected element keys/bounds/labels
  in `--tree`, and golden parity on `--snap`. Do **not** fail on `8.33 ms` frame times.
- **`local` tier (reference GPU, e.g., AMD Radeon 780M / RADV):** assert all `ci` checks
  **plus** `0` frames over `8.33 ms` at `--fps 120`.
