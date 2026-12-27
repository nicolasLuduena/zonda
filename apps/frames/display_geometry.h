// Shared display-matrix orientation and SAR display-geometry math for Zonda media packages.
// Canonical single source of truth shared by `apps/frames/frames.c` and
// `apps/media_import/media_import.c`.
#pragma once

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>

__extension__ typedef unsigned __int128 zonda_dg_u128;

static const uint32_t ZONDA_DG_MAX_CANVAS_DIMENSION = 16384u;
static const uint32_t ZONDA_DG_MAX_STRETCHED_SIDE = 8192u;
static const uint64_t ZONDA_DG_MAX_STRETCHED_PIXELS = (1ULL << 26);
static const uint32_t ZONDA_DG_MAX_STRETCH = 4096u;

typedef struct Orientation {
    bool transpose;
    bool reverse_columns;
    bool reverse_rows;
} Orientation;

typedef struct DisplayGeometry {
    uint32_t square_width;
    uint32_t square_height;
    Orientation orientation;
} DisplayGeometry;

static inline uint64_t zonda_dg_uabs_i32(int32_t v) {
    return v < 0 ? (uint64_t)(-(int64_t)v) : (uint64_t)v;
}

static inline bool zonda_dg_matrix_dominates(int32_t m0, int32_t m1, int32_t n0, int32_t n1) {
    const uint64_t MAX_SKEW = 64ULL;
    uint64_t ma = zonda_dg_uabs_i32(m0);
    uint64_t mb = zonda_dg_uabs_i32(m1);
    uint64_t na = zonda_dg_uabs_i32(n0);
    uint64_t nb = zonda_dg_uabs_i32(n1);
    uint64_t least = ma < mb ? ma : mb;
    uint64_t worst = na > nb ? na : nb;
    return least > 0 && worst * MAX_SKEW <= least;
}

static inline Orientation orientation_from_display_matrix(const uint8_t *bytes, size_t len) {
    Orientation upright = { false, false, false };
    if (!bytes || len < 20) return upright;
    int32_t cells[5];
    memcpy(cells, bytes, sizeof(cells));
    int32_t a = cells[0];
    int32_t b = cells[1];
    int32_t c = cells[3];
    int32_t d = cells[4];
    if (zonda_dg_matrix_dominates(a, d, b, c)) {
        return (Orientation){
            .transpose = false,
            .reverse_columns = a < 0,
            .reverse_rows = d < 0,
        };
    }
    if (zonda_dg_matrix_dominates(b, c, a, d)) {
        return (Orientation){
            .transpose = true,
            .reverse_columns = b < 0,
            .reverse_rows = c < 0,
        };
    }
    return upright;
}

static inline zonda_dg_u128 zonda_dg_isqrt_u128(zonda_dg_u128 n) {
    if (n < 2u) return n;
    int bits = 0;
    zonda_dg_u128 tmp = n;
    while (tmp > 0u) {
        tmp >>= 1;
        bits++;
    }
    zonda_dg_u128 x = (zonda_dg_u128)1u << ((bits + 1) / 2);
    for (;;) {
        zonda_dg_u128 y = (x + n / x) >> 1;
        if (y >= x) return x;
        x = y;
    }
}

static inline void zonda_dg_fit_stretched(
    uint64_t width, uint32_t coded_width, uint32_t coded_height, uint32_t *out_w, uint32_t *out_h
) {
    uint64_t max_sat = (uint64_t)coded_width * (uint64_t)ZONDA_DG_MAX_STRETCH;
    uint32_t max_stretch_u32 = max_sat > UINT32_MAX ? UINT32_MAX : (uint32_t)max_sat;
    uint32_t max_width = ZONDA_DG_MAX_STRETCHED_SIDE;
    if (coded_width > max_width) max_width = coded_width;
    if (coded_height > max_width) max_width = coded_height;
    if (max_stretch_u32 < max_width) max_width = max_stretch_u32;

    uint64_t coded_pixels = (uint64_t)coded_width * (uint64_t)coded_height;
    uint64_t max_pixels =
        ZONDA_DG_MAX_STRETCHED_PIXELS > coded_pixels ? ZONDA_DG_MAX_STRETCHED_PIXELS : coded_pixels;

    if (width <= (uint64_t)max_width && width * (uint64_t)coded_height <= max_pixels) {
        *out_w = (uint32_t)width;
        *out_h = coded_height;
        return;
    }

    zonda_dg_u128 wide = (zonda_dg_u128)(width > 1ULL ? width : 1ULL);
    zonda_dg_u128 tall = (zonda_dg_u128)(coded_height > 1u ? coded_height : 1u);
    zonda_dg_u128 widest = zonda_dg_isqrt_u128(((zonda_dg_u128)max_pixels * wide) / tall);
    zonda_dg_u128 fitted_w = widest;
    if (fitted_w < 1u) fitted_w = 1u;
    if (fitted_w > (zonda_dg_u128)max_width) fitted_w = (zonda_dg_u128)max_width;
    zonda_dg_u128 fitted_h = (fitted_w * tall) / wide;
    if (fitted_h < 1u) fitted_h = 1u;

    *out_w = fitted_w <= UINT32_MAX ? (uint32_t)fitted_w : max_width;
    *out_h = fitted_h <= UINT32_MAX ? (uint32_t)fitted_h : coded_height;
}

static inline bool zonda_display_geometry_compute(
    uint32_t coded_width,
    uint32_t coded_height,
    int32_t sar_num,
    int32_t sar_den,
    Orientation orientation,
    DisplayGeometry *out
) {
    if (!out || coded_width == 0 || coded_height == 0 || coded_width > ZONDA_DG_MAX_CANVAS_DIMENSION ||
        coded_height > ZONDA_DG_MAX_CANVAS_DIMENSION) {
        return false;
    }
    uint64_t num = 1ULL;
    uint64_t den = 1ULL;
    if (sar_num > 0 && sar_den > 0) {
        num = (uint64_t)sar_num;
        den = (uint64_t)sar_den;
    }
    uint64_t stretched = ((uint64_t)coded_width * num + den / 2ULL) / den;
    if (stretched < 1ULL) stretched = 1ULL;

    uint32_t sq_w = 0;
    uint32_t sq_h = 0;
    zonda_dg_fit_stretched(stretched, coded_width, coded_height, &sq_w, &sq_h);
    out->square_width = sq_w;
    out->square_height = sq_h;
    out->orientation = orientation;
    return true;
}

static inline void display_geometry_size(DisplayGeometry g, uint32_t *out_w, uint32_t *out_h) {
    if (g.orientation.transpose) {
        *out_w = g.square_height;
        *out_h = g.square_width;
    } else {
        *out_w = g.square_width;
        *out_h = g.square_height;
    }
}
