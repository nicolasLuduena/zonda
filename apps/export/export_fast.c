// Fast BGRA8->RGBA8 readback conversion (bit-exact with `crates/zonda-render/src/offscreen.rs`)
// and Linux RSS / monotonic timing helpers for `apps/export`.
#define _GNU_SOURCE
#pragma STDC FP_CONTRACT OFF

#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <time.h>

static inline uint8_t float_to_u8(float v) {
    if (v < 0.0f) v = 0.0f;
    if (v > 1.0f) v = 1.0f;
    return (uint8_t)roundf(v * 255.0f);
}

// Converts mapped premultiplied BGRA8 rows directly into tightly packed straight RGBA8 pixels,
// matching `decode_readback_to_rgba8` / `unpremultiply_u8` in `crates/zonda-render/src/offscreen.rs`.
int32_t export_bgra8_unpremultiply_to_rgba8(
    uint64_t mapped_ptr_raw,
    uint32_t padded_row_bytes,
    uint32_t width,
    uint32_t height,
    uint8_t *rgba_out,
    size_t rgba_len
) {
    if (mapped_ptr_raw == 0 || rgba_out == NULL || width == 0 || height == 0) {
        return -1;
    }
    uint64_t row_bytes = (uint64_t)width * 4ULL;
    if ((uint64_t)padded_row_bytes < row_bytes) {
        return -1;
    }
    uint64_t expected_len = row_bytes * (uint64_t)height;
    if ((uint64_t)rgba_len != expected_len) {
        return -1;
    }

    const uint8_t *mapped = (const uint8_t *)(uintptr_t)mapped_ptr_raw;
    for (uint32_t row = 0; row < height; row++) {
        const uint8_t *src = mapped + (size_t)row * (size_t)padded_row_bytes;
        uint8_t *dst = rgba_out + (size_t)row * (size_t)row_bytes;
        for (uint32_t x = 0; x < width; x++) {
            uint8_t b = src[0];
            uint8_t g = src[1];
            uint8_t r = src[2];
            uint8_t a = src[3];
            if (a == 255U) {
                dst[0] = r;
                dst[1] = g;
                dst[2] = b;
                dst[3] = 255U;
            } else if (a == 0U) {
                dst[0] = 0U;
                dst[1] = 0U;
                dst[2] = 0U;
                dst[3] = 0U;
            } else {
                float af = (float)a / 255.0f;
                dst[0] = float_to_u8((float)r / 255.0f / af);
                dst[1] = float_to_u8((float)g / 255.0f / af);
                dst[2] = float_to_u8((float)b / 255.0f / af);
                dst[3] = a;
            }
            src += 4;
            dst += 4;
        }
    }
    return 0;
}

static int64_t read_proc_status_kb(const char *field_prefix) {
    FILE *f = fopen("/proc/self/status", "re");
    if (!f) return -1;
    char line[256];
    size_t plen = strlen(field_prefix);
    int64_t value = -1;
    while (fgets(line, sizeof(line), f)) {
        if (strncmp(line, field_prefix, plen) == 0) {
            unsigned long long kb = 0;
            if (sscanf(line + plen, "%llu", &kb) == 1) {
                value = (int64_t)kb;
            }
            break;
        }
    }
    fclose(f);
    return value;
}

int64_t export_vmrss_kb(void) {
    return read_proc_status_kb("VmRSS:");
}

int64_t export_vmhwm_kb(void) {
    return read_proc_status_kb("VmHWM:");
}

uint64_t export_monotonic_ns(void) {
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) {
        return 0;
    }
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}
