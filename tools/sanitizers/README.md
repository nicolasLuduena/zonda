# C Sanitizer Suite (ASan, LSan, UBSan, TSan)

One command builds and runs every C test suite across Zonda's native C layers under AddressSanitizer, LeakSanitizer, UndefinedBehaviorSanitizer, and ThreadSanitizer:

```bash
tools/check-c-sanitizers
```

Companion Blood release-hardening suites (scale, close-release, >8,192 px video, rapid resize, GPU device loss) and the 60-minute live studio soak:

```bash
tools/heavy tools/blood test apps/player -k "video wider than 8192 px"
tools/heavy tools/blood test apps/zonda_ui -k "release hardening:"
harness/soak/run studio out/zondad --ui out/zonda_ui --mock-acp out/zonda-mock-acp --minutes 60
```

## Coverage

### ASan + LSan + UBSan (14 suites)

| Suite | C sources covered | LSan suppressions |
| --- | --- | --- |
| `player` | `apps/player/{source,decode,mixer,sound_ring,sound_linux,sample,sample_linux,hover,hover_linux}.c` (multi-lane decode, >8,192 px downscaling, `16384x2` even clamping, `16384x12288` area-bomb rejection, mixer, lock-free sound ring, hover preview, short samples) | None |
| `player-sound` | `apps/player/{sound_ring,sound_linux,sound_test}.c` (cue isolation, fade, seqlock marks) | None |
| `frames` | `apps/frames/frames.c` (time math, probing, sync sessions, >8,192 px video, YUV420P->RGBA8, async handoff) | None |
| `encode` | `apps/encode/encode.c` (H.264+AAC MP4 muxing, staged temp files, early destroy, dimension/NULL/path guards, concurrent encodes) | None |
| `media_import` | `apps/media_import/media_import.c` (SHA-256, bounded reads, directory inspection, video/audio probe, WAV extraction, asset copy, fault injection) | None |
| `mix` | `apps/mix/mix.c` (audio probe, windowed 48 kHz stereo resampling, streaming, adversarial inputs, concurrent threads) | None |
| `text` | `apps/text/bundled_fonts.c` + patched `libzonda_harfbuzz.a` (all bundled + COLRv1 emoji fonts shaped through HarfBuzz) | None |
| `https_client` | `pkg/https_client/https_shim.c` (cancel tokens, async DNS threads, HTTP requests, response size bounds, cancellation, concurrent threads) | None |
| `helpers` | `apps/export/export_fast.c`, `apps/media_open/{media_open.h,watch.c}`, `apps/render/device_key.c` | None |
| `ui-core` | `vendor/blood/pkg/ui/{ui_host_table_test.c,ui_shell_core_test.c}` | None |
| `ui-input` | `vendor/blood/pkg/ui/linux/{shell,wayland,x11,wgpu,text,a11y,protocols}_linux.c` via `apps/input_check/host_test.c` | `lsan.supp` (Mesa ICD) |
| `ui-gpu` | `vendor/blood/pkg/ui/linux/{shell,wayland,x11,wgpu,text,a11y,protocols}_linux.c` via `apps/gpu_route/host_test.c` (bad textures, >max_dim, lost GPU device, rapid resize, unseen memory, parent-process LSan host lifecycle) | `lsan.supp` (Mesa ICD) |
| `ui-emoji` | `vendor/blood/pkg/ui/linux/{shell,wgpu,text,a11y,protocols}_linux.c` via `apps/gpu_route/emoji_test.c` | `lsan.supp` (Mesa ICD) |
| `ui-dialog` | `vendor/blood/pkg/ui/linux/{dialog,shell,wgpu,text,a11y,protocols}_linux.c` via `apps/dialog_check/dialog_test.c` against a private D-Bus + fake portal | `lsan.supp` (Mesa ICD) |

### TSan (10 suites)

| Suite | Threaded subsystems covered | TSan suppressions |
| --- | --- | --- |
| `player-sound` | Concurrent seqlock cue/mark writer vs reader | None |
| `player` | Full Zonda thread concurrency (4 video lanes, audio decoder, multi-clip mixer, RT sound ring consumer, hover video/audio workers, detached sample thread) with single-threaded FFmpeg H.264 decoder (`-DZONDA_TSAN_SINGLE_THREAD_DECODE=1`) so every Zonda-vs-Zonda `AVFrame`/buffer handoff is verified unsuppressed | None |
| `player-mt-ffmpeg` | Same `apps/player` concurrency with multi-threaded FFmpeg H.264 frame-threading (`FILM_THREADS=4` / `threads=0`) | `tsan.supp` (FFmpeg H.264 workers) |
| `frames` | Concurrent `frames_async_open` worker threads with rapid seek/frame requests, handoff, and buffer recycling | None |
| `mix` | Concurrent multi-threaded `mix_probe_audio`, `mix_decode_window_48k_stereo`, and `mix_stream_*` | None |
| `encode` | Concurrent multi-threaded MP4 encoding and process-wide one-time FFmpeg initialization | None |
| `media_import` | Concurrent multi-threaded media probing and process-wide one-time FFmpeg initialization | None |
| `https_client` | Concurrent HTTP requests, async DNS lookup threads, and atomic cancellation tokens | None |
| `helpers` | Concurrent monotonic `render_next_device_key` across threads | None |
| `ui-core` | Concurrent lock-free handle table (`ui_host_table_test.c`) | None |

## Options

```bash
tools/check-c-sanitizers --list          # print all suite names
tools/check-c-sanitizers --asan-only     # run only ASan+LSan+UBSan suites
tools/check-c-sanitizers --tsan-only     # run only TSan suites
tools/check-c-sanitizers --filter player # run suites matching substring (fails if 0 match)
```

## Suppressions

Checked-in suppression files live alongside this README and are **never exported globally**:

- `tools/sanitizers/lsan.supp`: applied only to the four Vulkan/wgpu suites (`ui-input`, `ui-gpu`, `ui-emoji`, `ui-dialog`) for Mesa RADV's dlclosed 128-byte `__pthread_once` table.
- `tools/sanitizers/tsan.supp`: applied only to `tsan:player-mt-ffmpeg` for uninstrumented system FFmpeg H.264 frame-threading workers (`av:h264:df*`).
- Zero UBSan suppressions are used; every suite runs with `UBSAN_OPTIONS=halt_on_error=1:print_stacktrace=1`.
