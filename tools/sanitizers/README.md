# C Sanitizer Suite (ASan, LSan, UBSan, TSan)

One command builds and runs every C test suite across Zonda's native C layers under AddressSanitizer, LeakSanitizer, UndefinedBehaviorSanitizer, and ThreadSanitizer:

```bash
tools/check-c-sanitizers
```

## Coverage

### ASan + LSan + UBSan

| Suite | C sources covered |
| --- | --- |
| `player` | `apps/player/{source,decode,mixer,sound_ring,sound_linux,sample,sample_linux,hover,hover_linux}.c` (multi-lane decode, >8,192 px downscaling, mixer, lock-free sound ring, hover preview, short samples) |
| `player-sound` | `apps/player/{sound_ring,sound_linux,sound_test}.c` (cue isolation, fade, seqlock marks) |
| `frames` | `apps/frames/frames.c` (time math, probing, sync sessions, >8,192 px video, YUV420P->RGBA8, async handoff) |
| `encode` | `apps/encode/encode.c` (H.264+AAC MP4 muxing, staged temp files, early destroy, dimension/path guards, concurrent encodes) |
| `media_import` | `apps/media_import/media_import.c` (SHA-256, bounded reads, directory inspection, video/audio probe, WAV extraction, asset copy, fault injection) |
| `mix` | `apps/mix/mix.c` (audio probe, windowed 48 kHz stereo resampling, streaming, adversarial inputs, concurrent threads) |
| `text` | `apps/text/bundled_fonts.c` + patched `libzonda_harfbuzz.a` (all bundled + COLRv1 emoji fonts shaped through HarfBuzz) |
| `https_client` | `pkg/https_client/https_shim.c` (cancel tokens, async DNS threads, HTTP requests, response size bounds, cancellation, concurrent threads) |
| `helpers` | `apps/export/export_fast.c`, `apps/media_open/{media_open.h,watch.c}`, `apps/render/device_key.c` |
| `ui-core` | `vendor/blood/pkg/ui/{ui_host_table_test.c,ui_shell_core_test.c}` |
| `ui-input` | `vendor/blood/pkg/ui/linux/{shell,wayland,x11,wgpu,text,a11y,protocols}_linux.c` via `apps/input_check/host_test.c` |
| `ui-gpu` | `vendor/blood/pkg/ui/linux/{shell,wayland,x11,wgpu,text,a11y,protocols}_linux.c` via `apps/gpu_route/host_test.c` (bad textures, >max_dim, lost GPU device, rapid resize, unseen memory) |
| `ui-emoji` | `vendor/blood/pkg/ui/linux/{shell,wgpu,text,a11y,protocols}_linux.c` via `apps/gpu_route/emoji_test.c` |
| `ui-dialog` | `vendor/blood/pkg/ui/linux/{dialog,shell,wgpu,text,a11y,protocols}_linux.c` via `apps/dialog_check/dialog_test.c` against a private D-Bus + fake portal |

### TSan (data-race detection)

| Suite | Threaded subsystems covered |
| --- | --- |
| `player-sound` | Concurrent seqlock cue/mark writer vs reader |
| `player` | Multi-lane video decoder threads, audio decoder thread, multi-clip mixer thread, concurrent `sound_ring_render` consumer thread, hover video/audio worker threads, detached sample thread |
| `frames` | Concurrent `frames_async_open` worker threads with rapid seek/frame requests, handoff, and buffer recycling |
| `mix` | Concurrent multi-threaded `mix_probe_audio`, `mix_decode_window_48k_stereo`, and `mix_stream_*` |
| `encode` | Concurrent multi-threaded MP4 encoding and one-time FFmpeg initialization |
| `media_import` | Concurrent multi-threaded media probing and one-time FFmpeg initialization |
| `https_client` | Concurrent HTTP requests, async DNS lookup threads, and atomic cancellation tokens |
| `helpers` | Concurrent monotonic `render_next_device_key` across threads |
| `ui-core` | Concurrent lock-free handle table (`ui_host_table_test.c`) |

## Options

```bash
tools/check-c-sanitizers --list          # print all suite names
tools/check-c-sanitizers --asan-only     # run only ASan+LSan+UBSan suites
tools/check-c-sanitizers --tsan-only     # run only TSan suites
tools/check-c-sanitizers --filter player # run suites matching substring
```

## Suppressions

Checked-in suppression files live alongside this README:

- `tools/sanitizers/lsan.supp`: third-party leaks suppressed one by one with reasons.
- `tools/sanitizers/tsan.supp`: uninstrumented third-party library races suppressed one by one with reasons.
- Zero UBSan suppressions are used; every suite runs with `UBSAN_OPTIONS=halt_on_error=1:print_stacktrace=1`.
