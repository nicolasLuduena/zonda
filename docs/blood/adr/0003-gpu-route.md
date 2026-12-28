# Blood ADR-0003: Zonda's renderer draws on the window's GPU device

- **Status:** Accepted
- **Date:** 2026-12-22

## Context

The canvas must show what Zonda's renderer draws, every refresh, without a trip through the CPU. A texture can only be sampled by the device that made it, and Blood's window host makes a private device for each window. The same renderer must also run with no window, for export and the daemon.

## Decision

The window owns the device and lends it. `ui` gains three calls for Linux windows (`vendor/blood/pkg/ui/window/linux_gpu.blood`):

    window.lend_gpu() -> Option<ui.LentGpu>          // { id, device, queue }
    window.show_texture(slot, texture) -> bool       // a WGPUTexture, not a view
    window.lent_adapter() -> u64                     // the WGPUAdapter of that device, or 0

`show_texture` is all a slot needs: nothing has to be uploaded to it first.

- **Renderer.** It takes a device and a queue as parameters and never asks where they came from. It calls wgpu straight from Blood, with no C of ours.
- **Device changes.** `LentGpu.id` is never reused, the same job as Rust's `DeviceKey`. A new one means: rebuild everything.
- **A lost device.** Ask `lend_gpu` before drawing each frame. Once the host knows that the device is gone, `lend_gpu` answers `.None`, uploads and `show_texture` answer `false`, and `present` answers 0 without submitting. The host does not make a new device: the app saves its state, closes the window and opens another, which has its own device.
- **A bad image.** The host refuses it, answers `false` and keeps what the slot showed. That covers a texture that is too large, from another window, of the wrong kind or already destroyed. If the app destroys a texture while it is shown, the slot goes blank.
- **Order.** The renderer submits to the lent queue before `present`; the texture is then in that frame. wgpu inserts the barriers. One texture is enough, and it can be drawn again at any time.
- **Other threads.** They may write to a buffer on the lent queue (`wgpuQueueWriteBuffer`), and do nothing else with the GPU: a film's decoders pack their pictures that way, and the renderer copies them to textures in the frame that shows them (#375). The UI thread makes the buffers and lets go of them. Before it lets go of the device, it waits until no thread writes (`player_film_gpu(0)`). They hold back while the UI thread draws a frame (`player_film_hold`) and let it go first when the processors are busy.
- **Which card.** `window.lent_adapter()` is the `WGPUAdapter` the device came from, or 0. It only names the card (`render.adapter_of`), for the settings: wgpu-native v29 can't say that from the device.
- **Lifetime.** The host's bind group keeps the texture alive, and wgpu keeps that alive for frames in flight. To resize, make a new texture, show it, and drop the old one at once.
- **Format.** Any filterable 2D format, premultiplied and sRGB-encoded, as `srgb_blend = true` gives. `Bgra8Unorm` and `Rgba16Float` are both tested. The `*Srgb` formats are refused: sampling one decodes it, and the host's shader would decode it again.
- **Large video.** The device takes at most 8,192 pixels a side. The media layer scales a larger video down while decoding, before the upload (8K, 7,680 wide, fits). The host only refuses it, as `zonda-render` does.
- **Hidden windows.** A window that draws nothing submits nothing, so its uploads would wait in memory without end. The host submits them every 32 MB.
- **Sharpness.** Size the image from `Window.pixel_size` so that one texel is one device pixel.

## Evidence

`apps/gpu_route` draws the unmodified `shape.wgsl` this way. Its texture has the same bytes as `zonda-render`'s at three sizes in both formats, and `Bgra8Unorm` reaches the screen unchanged. A run of 1,000 frames makes one device, two submits per frame, and no readback.

- `apps/gpu_route/parity/run` repeats the comparison with `zonda-render`. It needs the Rust toolchain.
- `tools/blood test gpu_route` runs `host_test.c`, which makes each bad call above in a process of its own, with no window.
- After 200, 400 and 600 frames of 1080p video sent to a window that draws nothing, the process holds 228 MB each time. Before the 32 MB rule it held 867, 1,380 and 2,022 MB.

## Rejected

- **Our renderer owns the device and gives it to `ui`.** The host creates it with the window's surface; reversing that is a far larger patch.
- **Drawing inside ui's own render pass.** Ties our pipelines to its format and pass, and rules out multi-pass effects.
- **Uploading pixels from the CPU.** Fine for decoded video, but a readback per frame for our own output.
- **Upstream's `blood_linux_post_next`.** Off-screen only.

## Consequences

- Each window has its own device, so two windows cannot share textures. They do share one `WGPUInstance`, which is what lets the host refuse the other's texture. A texture from an instance the app made itself still ends the program.
- `ui` blends in linear light and the Rust UI in sRGB. An opaque canvas matches exactly; a see-through one will differ at its translucent pixels.
- The device has wgpu's default limits: textures up to 8,192 pixels a side, and no optional features.
- A real GPU loss can still end the program. wgpu-native v29 aborts when a submit, a poll or an acquire is the first call to notice it. The host asks just before each submit, which leaves a small gap, and the renderer's own submits have the same one. Closing the gap needs a change in wgpu-native. The tests lose the device on purpose, with `wgpuDeviceDestroy`; no real driver reset was tried.
- A lost device is leaked when its window closes, because releasing it would abort too.
- This is Linux only. macOS has its own call upstream; Windows has none.
