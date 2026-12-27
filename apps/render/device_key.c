/* Process-wide monotonic atomic DeviceKey generator matching
 * `crates/zonda-render/src/offscreen.rs` (`NEXT_DEVICE_KEY: AtomicU64`),
 * plus portable microsecond sleep for wgpu adapter/device polling. */
#if !defined(_WIN32) && !defined(_POSIX_C_SOURCE)
#define _POSIX_C_SOURCE 200809L
#endif
#include <stdatomic.h>
#include <stdint.h>
#ifdef _WIN32
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#else
#include <time.h>
#endif

/* Start in the upper half of positive i64 space (bit 62 set) so offscreen keys
 * are strictly non-zero, monotonic, never repeat after device close, and can
 * never collide with `ui.Window.lend_gpu()` IDs which start at 1. */
static _Atomic uint64_t g_render_next_device_key = (UINT64_C(1) << 62) + UINT64_C(1);

uint64_t render_next_device_key(void) {
    return atomic_fetch_add_explicit(&g_render_next_device_key, UINT64_C(1), memory_order_relaxed);
}

int32_t render_sleep_us(uint32_t us) {
    if (us == 0u) return 0;
#ifdef _WIN32
    DWORD ms = (us + 999u) / 1000u;
    Sleep(ms > 0u ? ms : 1u);
    return 0;
#else
    struct timespec ts;
    ts.tv_sec = (time_t)(us / 1000000u);
    ts.tv_nsec = (long)((us % 1000000u) * 1000u);
    (void)nanosleep(&ts, NULL);
    return 0;
#endif
}
