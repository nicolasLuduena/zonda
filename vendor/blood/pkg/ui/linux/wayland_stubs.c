// The optional WaylandHost extension remains callable on other desktop hosts
// and on Linux builds without the desktop development headers.
#include <stdint.h>
#ifdef __linux__
#include "ui_linux.h"
#endif

#if !defined(UI_LINUX_HAS_SHELL) || !UI_LINUX_HAS_SHELL
void blood_linux_stage_layer(const void *request, uint64_t count) {
    (void)request; (void)count;
}
uint64_t blood_linux_layer_active(uint64_t handle) {
    (void)handle;
    return 0;
}
#endif

// On non-Linux hosts (macOS and Windows), Linux-specific lent-GPU hooks fail closed cleanly
// (returning 0 so callers like zonda_ui fall back to OffscreenGpu + upload_external_premul),
// and legacy blood_linux_* timing/YUV names forward to the unified blood_ui_* implementations.
#ifndef __linux__
uint64_t blood_ui_next_shown_ns(uint64_t host, uint64_t *refresh_ns);
uint64_t blood_ui_upload_external_yuv420(
    uint64_t host, uint64_t slot, const uint8_t *const planes[3], const uint32_t strides[3], uint32_t w, uint32_t h
);

uint64_t blood_linux_lend_gpu(uint64_t host, void **device, void **queue) {
    (void)host;
    if (device) *device = 0;
    if (queue) *queue = 0;
    return 0uLL;
}
uint64_t blood_linux_lent_adapter(uint64_t host, void **adapter) {
    (void)host;
    if (adapter) *adapter = 0;
    return 0uLL;
}
uint64_t blood_linux_show_texture(uint64_t host, uint64_t slot, void *texture) {
    (void)host; (void)slot; (void)texture;
    return 0uLL;
}
uint64_t blood_linux_next_shown_ns(uint64_t host, uint64_t *refresh_ns) {
    return blood_ui_next_shown_ns(host, refresh_ns);
}
uint64_t blood_linux_upload_external_yuv420(
    uint64_t host, uint64_t slot, const uint8_t *const planes[3], const uint32_t strides[3], uint32_t w, uint32_t h
) {
    return blood_ui_upload_external_yuv420(host, slot, planes, strides, w, h);
}
#endif
