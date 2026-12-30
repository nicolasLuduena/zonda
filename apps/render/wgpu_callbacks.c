/* Native C ABI callbacks for wgpu-native v29.0.1.1 (`webgpu.h`).
 *
 * Every WebGPU async callback takes a 16-byte `WGPUStringView` struct by value.
 * On System V AMD64 / AAPCS64 a 16-byte struct splits across two 64-bit
 * registers, whereas on Windows x64 (Microsoft ABI) any struct > 8 bytes is
 * passed via a single hidden pointer register, shifting `userdata1` and
 * `userdata2` by one slot if manually unpacked into two `u64` parameters.
 * Compiling these callbacks in C guarantees exact platform ABI matching.
 *
 * Publication flags (`done` / `lost`) use C11 release stores paired with
 * acquire loads (`render_wgpu_result_done`, `render_wgpu_is_lost`) so
 * `CALLBACK_ALLOW_SPONTANEOUS` invocations from driver worker threads are
 * race-free under TSan and weakly ordered architectures (arm64). */
#include <stdatomic.h>
#include <stddef.h>
#include <stdint.h>

typedef struct RenderWgpuStringView {
    const char *data;
    size_t len;
} RenderWgpuStringView;

typedef struct RenderAdapterResult {
    _Atomic uint32_t done;
    uint32_t status;
    uint64_t adapter;
} RenderAdapterResult;

typedef struct RenderDeviceResult {
    _Atomic uint32_t done;
    uint32_t status;
    uint64_t device;
} RenderDeviceResult;

typedef struct RenderMapResult {
    _Atomic uint32_t done;
    uint32_t status;
} RenderMapResult;

typedef struct RenderScopeResult {
    _Atomic uint32_t done;
    uint32_t had_error;
    uint32_t err_type;
} RenderScopeResult;

typedef struct RenderLostFlag {
    _Atomic uint32_t lost;
    uint32_t reason;
} RenderLostFlag;

typedef struct RenderScopeMessage {
    uint8_t *buf;
    uint64_t cap;
    uint64_t len;
} RenderScopeMessage;

_Static_assert(sizeof(size_t) == 8, "64-bit size_t required for WGPUStringView ABI");
_Static_assert(sizeof(_Atomic uint32_t) == 4 && _Alignof(_Atomic uint32_t) == 4, "atomic u32 layout mismatch");

_Static_assert(sizeof(RenderWgpuStringView) == 16, "WGPUStringView must be 16 bytes");
_Static_assert(offsetof(RenderWgpuStringView, data) == 0, "WGPUStringView.data offset");
_Static_assert(offsetof(RenderWgpuStringView, len) == 8, "WGPUStringView.len offset");

_Static_assert(sizeof(RenderAdapterResult) == 16, "AdapterResult layout mismatch");
_Static_assert(offsetof(RenderAdapterResult, done) == 0, "AdapterResult.done offset");
_Static_assert(offsetof(RenderAdapterResult, status) == 4, "AdapterResult.status offset");
_Static_assert(offsetof(RenderAdapterResult, adapter) == 8, "AdapterResult.adapter offset");

_Static_assert(sizeof(RenderDeviceResult) == 16, "DeviceResult layout mismatch");
_Static_assert(offsetof(RenderDeviceResult, done) == 0, "DeviceResult.done offset");
_Static_assert(offsetof(RenderDeviceResult, status) == 4, "DeviceResult.status offset");
_Static_assert(offsetof(RenderDeviceResult, device) == 8, "DeviceResult.device offset");

_Static_assert(sizeof(RenderMapResult) == 8, "MapResult layout mismatch");
_Static_assert(offsetof(RenderMapResult, done) == 0, "MapResult.done offset");
_Static_assert(offsetof(RenderMapResult, status) == 4, "MapResult.status offset");

_Static_assert(sizeof(RenderScopeResult) == 12, "ScopeResult layout mismatch");
_Static_assert(offsetof(RenderScopeResult, done) == 0, "ScopeResult.done offset");
_Static_assert(offsetof(RenderScopeResult, had_error) == 4, "ScopeResult.had_error offset");
_Static_assert(offsetof(RenderScopeResult, err_type) == 8, "ScopeResult.err_type offset");

_Static_assert(sizeof(RenderLostFlag) == 8, "LostFlag layout mismatch");
_Static_assert(offsetof(RenderLostFlag, lost) == 0, "LostFlag.lost offset");
_Static_assert(offsetof(RenderLostFlag, reason) == 4, "LostFlag.reason offset");

_Static_assert(sizeof(RenderScopeMessage) == 24, "ScopeMessage layout mismatch");
_Static_assert(offsetof(RenderScopeMessage, buf) == 0, "ScopeMessage.buf offset");
_Static_assert(offsetof(RenderScopeMessage, cap) == 8, "ScopeMessage.cap offset");
_Static_assert(offsetof(RenderScopeMessage, len) == 16, "ScopeMessage.len offset");

enum {
    RENDER_WGPU_STATUS_SUCCESS = 1u,
    RENDER_WGPU_ERROR_TYPE_NO_ERROR = 1u,
};

uint32_t render_wgpu_result_done(const void *cell) {
    if (!cell) return 0u;
    const _Atomic uint32_t *done = (const _Atomic uint32_t *)cell;
    return atomic_load_explicit(done, memory_order_acquire);
}

uint32_t render_wgpu_is_lost(const void *lost_ptr) {
    if (!lost_ptr) return 0u;
    const RenderLostFlag *lf = (const RenderLostFlag *)lost_ptr;
    return atomic_load_explicit(&lf->lost, memory_order_acquire);
}

void render_wgpu_on_adapter(
    uint32_t status,
    uint64_t adapter,
    RenderWgpuStringView message,
    void *user1,
    void *user2
) {
    (void)message;
    (void)user2;
    if (!user1) return;
    RenderAdapterResult *out = (RenderAdapterResult *)user1;
    out->status = status;
    out->adapter = (status == RENDER_WGPU_STATUS_SUCCESS) ? adapter : UINT64_C(0);
    atomic_store_explicit(&out->done, 1u, memory_order_release);
}

void render_wgpu_on_device(
    uint32_t status,
    uint64_t device,
    RenderWgpuStringView message,
    void *user1,
    void *user2
) {
    (void)message;
    (void)user2;
    if (!user1) return;
    RenderDeviceResult *out = (RenderDeviceResult *)user1;
    out->status = status;
    out->device = (status == RENDER_WGPU_STATUS_SUCCESS) ? device : UINT64_C(0);
    atomic_store_explicit(&out->done, 1u, memory_order_release);
}

void render_wgpu_on_lost(
    const uint64_t *device_ptr,
    uint32_t reason,
    RenderWgpuStringView message,
    void *user1,
    void *user2
) {
    (void)device_ptr;
    (void)message;
    (void)user2;
    if (!user1) return;
    RenderLostFlag *out = (RenderLostFlag *)user1;
    out->reason = reason;
    atomic_store_explicit(&out->lost, 1u, memory_order_release);
}

void render_wgpu_on_error(
    const uint64_t *device_ptr,
    uint32_t err_type,
    RenderWgpuStringView message,
    void *user1,
    void *user2
) {
    (void)device_ptr;
    (void)err_type;
    (void)message;
    (void)user1;
    (void)user2;
}

void render_wgpu_on_scope(
    uint32_t status,
    uint32_t err_type,
    RenderWgpuStringView message,
    void *user1,
    void *user2
) {
    if (!user1) return;
    RenderScopeResult *out = (RenderScopeResult *)user1;
    int is_err = (status != RENDER_WGPU_STATUS_SUCCESS) || (err_type != RENDER_WGPU_ERROR_TYPE_NO_ERROR);
    if (is_err) out->had_error = 1u;
    if (err_type != RENDER_WGPU_ERROR_TYPE_NO_ERROR) out->err_type = err_type;

    if (is_err && user2 && message.data) {
        RenderScopeMessage *said = (RenderScopeMessage *)user2;
        /* Keep the first error scope's message if multiple scopes report errors. */
        if (said->buf && said->cap != 0u && said->len == 0u) {
            uint64_t limit = said->cap;
            if ((uint64_t)message.len < limit) limit = (uint64_t)message.len;
            uint64_t wrote = 0u;
            while (wrote < limit) {
                uint8_t b = (uint8_t)message.data[wrote];
                if (b == 0u) break;
                said->buf[wrote] = b;
                wrote += 1u;
            }
            said->len = wrote;
        }
    }

    atomic_fetch_add_explicit(&out->done, 1u, memory_order_release);
}

void render_wgpu_on_map(
    uint32_t status,
    RenderWgpuStringView message,
    void *user1,
    void *user2
) {
    (void)message;
    (void)user2;
    if (!user1) return;
    RenderMapResult *out = (RenderMapResult *)user1;
    out->status = status;
    atomic_store_explicit(&out->done, 1u, memory_order_release);
}
