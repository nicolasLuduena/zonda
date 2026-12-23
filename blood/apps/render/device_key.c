/* Process-wide monotonic atomic DeviceKey generator matching
 * `crates/zonda-render/src/offscreen.rs` (`NEXT_DEVICE_KEY: AtomicU64`). */
#include <stdatomic.h>
#include <stdint.h>

/* Start in the upper half of positive i64 space (bit 62 set) so offscreen keys
 * are strictly non-zero, monotonic, never repeat after device close, and can
 * never collide with `ui.Window.lend_gpu()` IDs which start at 1. */
static _Atomic uint64_t g_render_next_device_key = (UINT64_C(1) << 62) + UINT64_C(1);

uint64_t render_next_device_key(void) {
    return atomic_fetch_add_explicit(&g_render_next_device_key, UINT64_C(1), memory_order_relaxed);
}
