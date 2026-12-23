# Blood ADR-0003: Zonda's renderer draws on the window's GPU device

- **Status:** Accepted
- **Date:** 2026-12-22

## Context

The canvas must show what Zonda's renderer draws, every refresh, without a trip through the CPU. A texture can only be sampled by the device that made it, and Blood's window host makes a private device for each window. The same renderer must also run with no window, for export and the daemon.

## Decision

The window owns the device and lends it. The host gains two calls (`vendor/blood/pkg/ui/linux/ui_linux.h`):

    uint64_t blood_linux_lend_gpu(uint64_t host, void **device, void **queue);
    uint64_t blood_linux_show_texture(uint64_t host, uint64_t slot, void *view);

- **Renderer.** It takes a device and a queue as parameters and never asks where they came from. It calls wgpu straight from Blood, with no C of ours.
- **Device changes.** `lend_gpu` answers a number that is never reused, the same job as Rust's `DeviceKey`. A new number means: rebuild everything.
- **Order.** The renderer submits to the lent queue before `present`; the texture is then in that frame. wgpu inserts the barriers. One texture is enough, and it can be drawn again at any time.
- **Lifetime.** The host's bind group keeps the texture alive, and wgpu keeps that alive for frames in flight. To resize, make a new texture, show it, and drop the old one at once.
- **Format.** Any filterable 2D format, premultiplied and sRGB-encoded, as `srgb_blend = true` gives. `Bgra8Unorm` and `Rgba16Float` are both tested.
- **Sharpness.** Size the image from `Window.pixel_size` so that one texel is one device pixel.

## Evidence

`apps/gpu_route` draws the unmodified `shape.wgsl` this way. Its texture has the same bytes as `zonda-render`'s at three sizes in both formats, and `Bgra8Unorm` reaches the screen unchanged. A run of 1,000 frames makes one device, two submits per frame, and no readback.

## Rejected

- **Our renderer owns the device and gives it to `ui`.** The host creates it with the window's surface; reversing that is a far larger patch.
- **Drawing inside ui's own render pass.** Ties our pipelines to its format and pass, and rules out multi-pass effects.
- **Uploading pixels from the CPU.** Fine for decoded video, but a readback per frame for our own output.
- **Upstream's `blood_linux_post_next`.** Off-screen only.

## Consequences

- Each window has its own device, so two windows cannot share textures.
- `ui` blends in linear light and the Rust UI in sRGB. An opaque canvas matches exactly; a see-through one will differ at its translucent pixels.
- The device has wgpu's default limits: textures up to 8,192 pixels a side, and no optional features.
- The host does not recover from a lost device, and neither does this route.
- This is Linux only. macOS has its own call upstream; Windows has none.
