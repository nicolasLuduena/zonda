// C23 FFmpeg random-access & sequential video frame decoder, display orientation/SAR geometry,
// planar YUV420P->RGBA8 conversion, and recycled 3-buffer async FrameHandoff for `frames`.
// Ported from `crates/zonda-media/src/{decode.rs, display.rs, handoff.rs}`.
#if defined(__clang__)
#pragma STDC FP_CONTRACT OFF
#elif defined(__GNUC__)
#pragma GCC optimize("fp-contract=off")
#endif

#include "../platform_compat.h"

#include <errno.h>
#include <limits.h>
#include <math.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include <libavcodec/avcodec.h>
#include <libavformat/avformat.h>
#include <libavutil/avutil.h>
#include <libavutil/dict.h>
#include <libavutil/error.h>
#include <libavutil/frame.h>
#include <libavutil/imgutils.h>
#include <libavutil/log.h>
#include <libavutil/pixdesc.h>
#include <libavutil/pixfmt.h>
#include <libavutil/rational.h>
#include <libswscale/swscale.h>

#include "../media_open/media_open.h"

__extension__ typedef __int128 i128;
__extension__ typedef unsigned __int128 u128;

// Constants matching `zonda-time`, `zonda-doc`, and `zonda-media`.
static const int64_t TICKS_PER_SECOND = 705600000LL;
static const uint32_t MAX_CANVAS_DIMENSION = 16384u;
static const uint32_t MAX_STRETCHED_SIDE = 8192u;
static const uint64_t MAX_STRETCHED_PIXELS = (1ULL << 26);
static const uint32_t MAX_STRETCH = 4096u;
static const uint64_t MAX_PROBE_PACKET_SCAN = 1000000ULL;
static const int64_t FORWARD_DECODE_WINDOW_SECS = 5LL;
static const size_t TRANSPOSED_ROWS = 8;
static const size_t MAX_RECYCLED_BUFFERS = 3;
static const int MAX_CONSECUTIVE_INVALID_READS = 64;

enum FramesStatus {
    FRAMES_OK = 0,
    FRAMES_ERR_PATH_TRAVERSAL = 1,
    FRAMES_ERR_IO = 2,
    FRAMES_ERR_OPEN_FAILED = 3,
    FRAMES_ERR_NO_VIDEO_STREAM = 4,
    FRAMES_ERR_DECODE_FAILED = 5,
    FRAMES_ERR_SEEK_FAILED = 6,
    FRAMES_ERR_INVALID_DIMENSIONS = 7,
    FRAMES_ERR_TIME_OVERFLOW = 8,
    FRAMES_ERR_TIME_ZERO_DEN = 9,
    FRAMES_ERR_FFMPEG_INIT = 10,
};

enum FramesColorSpace {
    FRAMES_CS_BT709 = 0,
    FRAMES_CS_BT601 = 1,
};

enum FramesColorRange {
    FRAMES_CR_LIMITED = 0,
    FRAMES_CR_FULL = 1,
};

typedef struct FramesProbeRaw {
    uint32_t width;
    uint32_t height;
    uint32_t fps_num;
    uint32_t fps_den;
    uint32_t is_yuv420p;
    uint32_t color_space;
    uint32_t color_range;
    uint32_t reserved;
    int64_t duration_ticks;
    uint64_t frame_count;
} FramesProbeRaw;

typedef struct FramesFrameMeta {
    uint64_t seq;
    int64_t pts_ticks;
    uint32_t width;
    uint32_t height;
    uint32_t y_stride;
    uint32_t uv_stride;
    uint32_t color_space;
    uint32_t color_range;
} FramesFrameMeta;

typedef struct FramesHandoffStatsRaw {
    uint64_t published_count;
    uint64_t overwritten_count;
    uint64_t recycled_count;
    uint64_t pool_len;
} FramesHandoffStatsRaw;

static zonda_once_t g_ffmpeg_init_once = ZONDA_ONCE_INIT;
static void do_ffmpeg_init(void) {
    av_log_set_level(AV_LOG_QUIET);
}
static void ensure_ffmpeg_initialized(void) {
    zonda_once(&g_ffmpeg_init_once, do_ffmpeg_init);
}

static void set_err(uint8_t *buf, size_t cap, const char *msg) {
    if (!buf || cap == 0) return;
    if (!msg) {
        buf[0] = '\0';
        return;
    }
    snprintf((char *)buf, cap, "%s", msg);
}

static void set_av_err(uint8_t *buf, size_t cap, int errnum) {
    if (!buf || cap == 0) return;
    if (av_strerror(errnum, (char *)buf, cap) != 0) {
        snprintf((char *)buf, cap, "FFmpeg error %d", errnum);
    }
}

static char *dup_path_bytes(const uint8_t *ptr, size_t len) {
    char *s = malloc(len + 1);
    if (!s) return NULL;
    if (len > 0 && ptr) memcpy(s, ptr, len);
    s[len] = '\0';
    return s;
}

// Matches `zonda_doc::validate_no_traversal`: rejects empty, NUL, and `..` segments.
static bool has_forbidden_path(const uint8_t *bytes, size_t len) {
    if (!bytes || len == 0) return true;
    size_t seg_start = 0;
    for (size_t i = 0; i <= len; i++) {
        if (i < len && bytes[i] == '\0') return true;
        bool is_sep = (i == len) || bytes[i] == '/' || bytes[i] == '\\';
        if (is_sep) {
            size_t seg_len = i - seg_start;
            if (seg_len == 2 && bytes[seg_start] == '.' && bytes[seg_start + 1] == '.') {
                return true;
            }
            seg_start = i + 1;
        }
    }
    return false;
}

// Validates path traversal + refuses symlinks, FIFOs, directories, devices, and empty files
// before FFmpeg ever touches the filesystem (prevents FIFO blocking and symlink following).
static int validate_regular_media_file(
    const uint8_t *path_ptr,
    size_t path_len,
    char **out_path,
    uint8_t *err_buf,
    size_t err_cap,
    int32_t *out_errno
) {
    *out_path = NULL;
    if (out_errno) *out_errno = 0;
    if (has_forbidden_path(path_ptr, path_len)) {
        set_err(err_buf, err_cap, "path traversal rejected");
        return FRAMES_ERR_PATH_TRAVERSAL;
    }
    char *path = dup_path_bytes(path_ptr, path_len);
    if (!path) {
        set_err(err_buf, err_cap, "out of memory");
        return FRAMES_ERR_OPEN_FAILED;
    }
    zonda_file_id lst;
    if (zonda_lstat_utf8(path, &lst) != 0) {
        int e = errno;
        if (out_errno) *out_errno = e;
        set_err(err_buf, err_cap, strerror(e));
        free(path);
        return FRAMES_ERR_IO;
    }
    if (lst.is_symlink) {
        set_err(err_buf, err_cap, "symlinked media files are refused");
        free(path);
        return FRAMES_ERR_OPEN_FAILED;
    }
    if (!lst.is_reg || lst.size <= 0) {
        set_err(err_buf, err_cap, "expected a non-empty regular video file");
        free(path);
        return FRAMES_ERR_OPEN_FAILED;
    }
    *out_path = path;
    return FRAMES_OK;
}

// ---- Exact 128-bit Ticks arithmetic matching `zonda-time`

static uint64_t uabs_i64(int64_t v) {
    return v < 0 ? (uint64_t)(-(v + 1)) + 1ULL : (uint64_t)v;
}

static bool signed_from_mag(uint64_t mag, bool negative, int64_t *out) {
    const uint64_t min_mag = (uint64_t)INT64_MAX + 1ULL;
    if (negative) {
        if (mag > min_mag) return false;
        if (mag == min_mag) {
            *out = INT64_MIN;
        } else {
            *out = -(int64_t)mag;
        }
        return true;
    }
    if (mag > (uint64_t)INT64_MAX) return false;
    *out = (int64_t)mag;
    return true;
}

static bool ticks_checked_add(int64_t a, int64_t b, int64_t *out) {
    i128 s = (i128)a + (i128)b;
    if (s < (i128)INT64_MIN || s > (i128)INT64_MAX) return false;
    *out = (int64_t)s;
    return true;
}

static bool ticks_checked_sub(int64_t a, int64_t b, int64_t *out) {
    i128 d = (i128)a - (i128)b;
    if (d < (i128)INT64_MIN || d > (i128)INT64_MAX) return false;
    *out = (int64_t)d;
    return true;
}

// Exact port of `Ticks::from_time_base(pts, num, den)` (nearest tick, half away from zero).
static int ticks_from_time_base(int64_t pts, int64_t num, int64_t den, int64_t *out) {
    if (num <= 0 || den <= 0) return FRAMES_ERR_TIME_ZERO_DEN;
    bool negative = pts < 0;
    uint64_t divisor = uabs_i64(den);
    u128 units = (u128)uabs_i64(pts) * (u128)uabs_i64(num);
    u128 whole = units / (u128)divisor;
    u128 part = units % (u128)divisor;
    if (whole > (u128)UINT64_MAX) return FRAMES_ERR_TIME_OVERFLOW;

    u128 scaled_part = part * (u128)TICKS_PER_SECOND;
    u128 extra = scaled_part / (u128)divisor;
    u128 rest = scaled_part % (u128)divisor;
    bool round_up = rest >= (u128)(divisor - divisor / 2ULL);

    u128 mag = whole * (u128)TICKS_PER_SECOND + extra + (round_up ? 1u : 0u);
    if (mag > (u128)UINT64_MAX) return FRAMES_ERR_TIME_OVERFLOW;
    if (!signed_from_mag((uint64_t)mag, negative, out)) return FRAMES_ERR_TIME_OVERFLOW;
    return FRAMES_OK;
}

// Exact port of `Ticks::to_time_base(ticks, num, den)` (floor toward -infinity).
static int ticks_to_time_base(int64_t ticks, int64_t num, int64_t den, int64_t *out) {
    if (num == 0 || den == 0) return FRAMES_ERR_TIME_ZERO_DEN;
    bool negative = ((ticks < 0) != (den < 0)) != (num < 0);
    u128 units = (u128)uabs_i64(ticks) * (u128)uabs_i64(den);
    u128 divisor = (u128)TICKS_PER_SECOND * (u128)uabs_i64(num);
    u128 q = units / divisor;
    u128 rem = units % divisor;
    if (negative && rem != 0) q += 1u;
    if (q > (u128)UINT64_MAX) return FRAMES_ERR_TIME_OVERFLOW;
    if (!signed_from_mag((uint64_t)q, negative, out)) return FRAMES_ERR_TIME_OVERFLOW;
    return FRAMES_OK;
}

static int frame_rate_frame_to_ticks(uint32_t fps_num, uint32_t fps_den, int64_t frame, int64_t *out) {
    if (fps_num == 0 || fps_den == 0) return FRAMES_ERR_TIME_ZERO_DEN;
    bool negative = frame < 0;
    u128 numerator = (u128)uabs_i64(frame) * (u128)TICKS_PER_SECOND * (u128)fps_den;
    u128 q = numerator / (u128)fps_num;
    u128 rem = numerator % (u128)fps_num;
    if (negative && rem != 0) q += 1u;
    if (q > (u128)UINT64_MAX) return FRAMES_ERR_TIME_OVERFLOW;
    if (!signed_from_mag((uint64_t)q, negative, out)) return FRAMES_ERR_TIME_OVERFLOW;
    return FRAMES_OK;
}

static int frame_rate_ticks_to_frame_floor(uint32_t fps_num, uint32_t fps_den, int64_t ticks, int64_t *out) {
    if (fps_num == 0 || fps_den == 0) return FRAMES_ERR_TIME_ZERO_DEN;
    bool negative = ticks < 0;
    u128 numerator = (u128)uabs_i64(ticks) * (u128)fps_num;
    u128 divisor = (u128)TICKS_PER_SECOND * (u128)fps_den;
    u128 q = numerator / divisor;
    u128 rem = numerator % divisor;
    if (negative && rem != 0) q += 1u;
    if (q > (u128)UINT64_MAX) return FRAMES_ERR_TIME_OVERFLOW;
    if (!signed_from_mag((uint64_t)q, negative, out)) return FRAMES_ERR_TIME_OVERFLOW;
    return FRAMES_OK;
}

static int64_t frame_rate_step_or_default(uint32_t fps_num, uint32_t fps_den) {
    if (fps_num > 0 && fps_den > 0) {
        u128 total = (u128)TICKS_PER_SECOND * (u128)fps_den;
        if (total % (u128)fps_num == 0) {
            u128 q = total / (u128)fps_num;
            if (q <= (u128)INT64_MAX) return (int64_t)q;
        }
    }
    return 33LL * (TICKS_PER_SECOND / 1000LL);
}

// ---- Display orientation and SAR geometry (port of `crates/zonda-media/src/display.rs`)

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

static uint64_t uabs_i32(int32_t v) {
    return v < 0 ? (uint64_t)(-(int64_t)v) : (uint64_t)v;
}

static bool matrix_dominates(int32_t m0, int32_t m1, int32_t n0, int32_t n1) {
    const uint64_t MAX_SKEW = 64ULL;
    uint64_t ma = uabs_i32(m0);
    uint64_t mb = uabs_i32(m1);
    uint64_t na = uabs_i32(n0);
    uint64_t nb = uabs_i32(n1);
    uint64_t least = ma < mb ? ma : mb;
    uint64_t worst = na > nb ? na : nb;
    return least > 0 && worst * MAX_SKEW <= least;
}

static Orientation orientation_from_display_matrix(const uint8_t *bytes, size_t len) {
    Orientation upright = { false, false, false };
    if (!bytes || len < 20) return upright;
    int32_t cells[5];
    memcpy(cells, bytes, sizeof(cells));
    int32_t a = cells[0];
    int32_t b = cells[1];
    int32_t c = cells[3];
    int32_t d = cells[4];
    if (matrix_dominates(a, d, b, c)) {
        return (Orientation){
            .transpose = false,
            .reverse_columns = a < 0,
            .reverse_rows = d < 0,
        };
    }
    if (matrix_dominates(b, c, a, d)) {
        return (Orientation){
            .transpose = true,
            .reverse_columns = b < 0,
            .reverse_rows = c < 0,
        };
    }
    return upright;
}

static u128 isqrt_u128(u128 n) {
    if (n < 2u) return n;
    int bits = 0;
    u128 tmp = n;
    while (tmp > 0u) {
        tmp >>= 1;
        bits++;
    }
    u128 x = (u128)1u << ((bits + 1) / 2);
    for (;;) {
        u128 y = (x + n / x) >> 1;
        if (y >= x) return x;
        x = y;
    }
}

static void fit_stretched(
    uint64_t width, uint32_t coded_width, uint32_t coded_height, uint32_t *out_w, uint32_t *out_h
) {
    uint64_t max_sat = (uint64_t)coded_width * (uint64_t)MAX_STRETCH;
    uint32_t max_stretch_u32 = max_sat > UINT32_MAX ? UINT32_MAX : (uint32_t)max_sat;
    uint32_t max_width = MAX_STRETCHED_SIDE;
    if (coded_width > max_width) max_width = coded_width;
    if (coded_height > max_width) max_width = coded_height;
    if (max_stretch_u32 < max_width) max_width = max_stretch_u32;

    uint64_t coded_pixels = (uint64_t)coded_width * (uint64_t)coded_height;
    uint64_t max_pixels = MAX_STRETCHED_PIXELS > coded_pixels ? MAX_STRETCHED_PIXELS : coded_pixels;

    if (width <= (uint64_t)max_width && width * (uint64_t)coded_height <= max_pixels) {
        *out_w = (uint32_t)width;
        *out_h = coded_height;
        return;
    }

    u128 wide = (u128)(width > 1ULL ? width : 1ULL);
    u128 tall = (u128)(coded_height > 1u ? coded_height : 1u);
    u128 widest = isqrt_u128(((u128)max_pixels * wide) / tall);
    u128 fitted_w = widest;
    if (fitted_w < 1u) fitted_w = 1u;
    if (fitted_w > (u128)max_width) fitted_w = (u128)max_width;
    u128 fitted_h = (fitted_w * tall) / wide;
    if (fitted_h < 1u) fitted_h = 1u;

    *out_w = fitted_w <= UINT32_MAX ? (uint32_t)fitted_w : max_width;
    *out_h = fitted_h <= UINT32_MAX ? (uint32_t)fitted_h : coded_height;
}

static int display_geometry_new(
    uint32_t coded_width,
    uint32_t coded_height,
    int32_t sar_num,
    int32_t sar_den,
    Orientation orientation,
    DisplayGeometry *out,
    uint32_t *out_bad_w,
    uint32_t *out_bad_h
) {
    if (coded_width == 0 || coded_height == 0 || coded_width > MAX_CANVAS_DIMENSION ||
        coded_height > MAX_CANVAS_DIMENSION) {
        if (out_bad_w) *out_bad_w = coded_width;
        if (out_bad_h) *out_bad_h = coded_height;
        return FRAMES_ERR_INVALID_DIMENSIONS;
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
    fit_stretched(stretched, coded_width, coded_height, &sq_w, &sq_h);
    out->square_width = sq_w;
    out->square_height = sq_h;
    out->orientation = orientation;
    return FRAMES_OK;
}

static void display_geometry_size(DisplayGeometry g, uint32_t *out_w, uint32_t *out_h) {
    if (g.orientation.transpose) {
        *out_w = g.square_height;
        *out_h = g.square_width;
    } else {
        *out_w = g.square_width;
        *out_h = g.square_height;
    }
}

static int display_geometry_of_stream(
    AVFormatContext *ictx,
    AVStream *st,
    int coded_w_i,
    int coded_h_i,
    DisplayGeometry *out,
    uint32_t *out_bad_w,
    uint32_t *out_bad_h
) {
    if (coded_w_i <= 0 || coded_h_i <= 0) {
        if (out_bad_w) *out_bad_w = coded_w_i > 0 ? (uint32_t)coded_w_i : 0u;
        if (out_bad_h) *out_bad_h = coded_h_i > 0 ? (uint32_t)coded_h_i : 0u;
        return FRAMES_ERR_INVALID_DIMENSIONS;
    }
    AVRational sar = av_guess_sample_aspect_ratio(ictx, st, NULL);
    Orientation orient = { false, false, false };
    const AVPacketSideData *sd = av_packet_side_data_get(
        st->codecpar->coded_side_data,
        st->codecpar->nb_coded_side_data,
        AV_PKT_DATA_DISPLAYMATRIX
    );
    if (sd && sd->data && sd->size >= 20) {
        orient = orientation_from_display_matrix(sd->data, sd->size);
    }
    return display_geometry_new(
        (uint32_t)coded_w_i,
        (uint32_t)coded_h_i,
        sar.num,
        sar.den,
        orient,
        out,
        out_bad_w,
        out_bad_h
    );
}

static int copy_plane_oriented(
    const uint8_t *src,
    int src_stride_i,
    size_t width,
    size_t height,
    Orientation orient,
    uint8_t *dst,
    size_t dst_len,
    uint8_t *err_buf,
    size_t err_cap
) {
    if (!src || !dst || width == 0 || height == 0 || src_stride_i <= 0) {
        set_err(err_buf, err_cap, "invalid plane size or stride");
        return FRAMES_ERR_DECODE_FAILED;
    }
    size_t src_stride = (size_t)src_stride_i;
    if (src_stride < width) {
        set_err(err_buf, err_cap, "invalid plane size or stride");
        return FRAMES_ERR_DECODE_FAILED;
    }
    if (width > SIZE_MAX / height || dst_len != width * height) {
        set_err(err_buf, err_cap, "destination plane size differs from the frame size");
        return FRAMES_ERR_DECODE_FAILED;
    }

    if (orient.transpose) {
        for (size_t first_row = 0; first_row < height; first_row += TRANSPOSED_ROWS) {
            size_t rows = height - first_row;
            if (rows > TRANSPOSED_ROWS) rows = TRANSPOSED_ROWS;
            size_t dst_start = orient.reverse_rows ? (height - first_row - rows) : first_row;
            const uint8_t *block = src + first_row * src_stride;
            for (size_t row = 0; row < width; row++) {
                size_t col = orient.reverse_columns ? (width - 1 - row) : row;
                uint8_t *dst_part = dst + row * height + dst_start;
                if (orient.reverse_rows) {
                    for (size_t k = 0; k < rows; k++) {
                        dst_part[rows - 1 - k] = block[k * src_stride + col];
                    }
                } else {
                    for (size_t k = 0; k < rows; k++) {
                        dst_part[k] = block[k * src_stride + col];
                    }
                }
            }
        }
    } else {
        for (size_t row = 0; row < height; row++) {
            size_t src_row = orient.reverse_rows ? (height - 1 - row) : row;
            const uint8_t *srow = src + src_row * src_stride;
            uint8_t *drow = dst + row * width;
            if (orient.reverse_columns) {
                for (size_t x = 0; x < width; x++) {
                    drow[width - 1 - x] = srow[x];
                }
            } else {
                memcpy(drow, srow, width);
            }
        }
    }
    return FRAMES_OK;
}

// ---- Color space / range mapping

static uint32_t map_color_space(enum AVColorSpace space) {
    if (space == AVCOL_SPC_BT470BG || space == AVCOL_SPC_SMPTE170M) {
        return FRAMES_CS_BT601;
    }
    return FRAMES_CS_BT709;
}

static bool is_full_range_format(enum AVPixelFormat fmt) {
    switch (fmt) {
        case AV_PIX_FMT_YUVJ411P:
        case AV_PIX_FMT_YUVJ420P:
        case AV_PIX_FMT_YUVJ422P:
        case AV_PIX_FMT_YUVJ440P:
        case AV_PIX_FMT_YUVJ444P:
            return true;
        default:
            return false;
    }
}

static uint32_t map_color_range(enum AVColorRange range, enum AVPixelFormat fmt) {
    if (range == AVCOL_RANGE_JPEG) return FRAMES_CR_FULL;
    if (range == AVCOL_RANGE_MPEG) return FRAMES_CR_LIMITED;
    return is_full_range_format(fmt) ? FRAMES_CR_FULL : FRAMES_CR_LIMITED;
}

// ---- VideoSource & probe helpers

static int best_video_stream(AVFormatContext *ictx) {
    int best = av_find_best_stream(ictx, AVMEDIA_TYPE_VIDEO, -1, -1, NULL, 0);
    if (best >= 0 && !(ictx->streams[best]->disposition & AV_DISPOSITION_ATTACHED_PIC)) {
        return best;
    }
    for (unsigned int i = 0; i < ictx->nb_streams; i++) {
        AVStream *st = ictx->streams[i];
        if (st->codecpar->codec_type == AVMEDIA_TYPE_VIDEO &&
            !(st->disposition & AV_DISPOSITION_ATTACHED_PIC)) {
            return (int)i;
        }
    }
    return -1;
}

static void extract_frame_rate(const AVStream *st, uint32_t *out_num, uint32_t *out_den) {
    AVRational candidates[2] = { st->avg_frame_rate, st->r_frame_rate };
    for (int i = 0; i < 2; i++) {
        if (candidates[i].num > 0 && candidates[i].den > 0) {
            *out_num = (uint32_t)candidates[i].num;
            *out_den = (uint32_t)candidates[i].den;
            return;
        }
    }
    *out_num = 30u;
    *out_den = 1u;
}

static int extract_start_time_ticks(const AVFormatContext *ictx, const AVStream *st, int64_t *out) {
    if (st->start_time != AV_NOPTS_VALUE && st->time_base.num > 0 && st->time_base.den > 0) {
        return ticks_from_time_base(st->start_time, st->time_base.num, st->time_base.den, out);
    }
    if (ictx->start_time != AV_NOPTS_VALUE) {
        return ticks_from_time_base(ictx->start_time, 1, AV_TIME_BASE, out);
    }
    *out = 0;
    return FRAMES_OK;
}

static int extract_duration_ticks(
    const AVFormatContext *ictx,
    const AVStream *st,
    uint32_t fps_num,
    uint32_t fps_den,
    int64_t *out
) {
    if (st->duration != AV_NOPTS_VALUE && st->duration > 0 && st->time_base.num > 0 &&
        st->time_base.den > 0) {
        return ticks_from_time_base(st->duration, st->time_base.num, st->time_base.den, out);
    }
    if (ictx->duration != AV_NOPTS_VALUE && ictx->duration > 0) {
        return ticks_from_time_base(ictx->duration, 1, 1000000LL, out);
    }
    if (st->nb_frames > 0) {
        return frame_rate_frame_to_ticks(fps_num, fps_den, st->nb_frames, out);
    }
    *out = 0;
    return FRAMES_OK;
}

static uint64_t count_video_packets(
    AVFormatContext *ictx,
    int video_stream_idx,
    int64_t duration_ticks,
    uint32_t fps_num,
    uint32_t fps_den
) {
    AVPacket *pkt = av_packet_alloc();
    uint64_t count = 0;
    uint64_t scanned = 0;
    int bad_reads = 0;
    while (pkt) {
        int r = av_read_frame(ictx, pkt);
        if (r == AVERROR_INVALIDDATA) {
            if (++bad_reads >= MAX_CONSECUTIVE_INVALID_READS) break;
            continue;
        }
        if (r < 0) break;
        bad_reads = 0;
        scanned++;
        if (scanned > MAX_PROBE_PACKET_SCAN) {
            av_packet_unref(pkt);
            break;
        }
        if (pkt->stream_index == video_stream_idx) {
            count++;
        }
        av_packet_unref(pkt);
    }
    av_packet_free(&pkt);
    if (count > 0) return count;
    if (duration_ticks > 0) {
        int64_t frames = 0;
        if (frame_rate_ticks_to_frame_floor(fps_num, fps_den, duration_ticks, &frames) ==
                FRAMES_OK &&
            frames > 0) {
            return (uint64_t)frames;
        }
    }
    return 0;
}

typedef struct VideoSource {
    AVFormatContext *ictx;
    int stream_index;
    AVCodecContext *decoder;
    DisplayGeometry geometry;
    AVRational time_base;
    int64_t stream_start_ticks;
} VideoSource;

static void video_source_close(VideoSource *s) {
    if (!s) return;
    avcodec_free_context(&s->decoder);
    avformat_close_input(&s->ictx);
    s->stream_index = -1;
}

static int video_source_open(
    const char *path,
    VideoSource *out,
    uint8_t *err_buf,
    size_t err_cap,
    uint32_t *out_bad_w,
    uint32_t *out_bad_h
) {
    memset(out, 0, sizeof(*out));
    out->stream_index = -1;
    ensure_ffmpeg_initialized();

    int r = media_open(&out->ictx, path, (char *)err_buf, err_cap);
    if (r < 0) return FRAMES_ERR_OPEN_FAILED;

    int vidx = best_video_stream(out->ictx);
    if (vidx < 0) {
        set_err(err_buf, err_cap, "no video stream found");
        video_source_close(out);
        return FRAMES_ERR_NO_VIDEO_STREAM;
    }
    out->stream_index = vidx;
    AVStream *st = out->ictx->streams[vidx];
    const AVCodec *codec = avcodec_find_decoder(st->codecpar->codec_id);
    if (!codec) {
        set_err(err_buf, err_cap, "decoder not found");
        video_source_close(out);
        return FRAMES_ERR_OPEN_FAILED;
    }
    out->decoder = avcodec_alloc_context3(codec);
    if (!out->decoder) {
        set_err(err_buf, err_cap, "out of memory allocating decoder context");
        video_source_close(out);
        return FRAMES_ERR_OPEN_FAILED;
    }
    r = avcodec_parameters_to_context(out->decoder, st->codecpar);
    if (r < 0) {
        set_av_err(err_buf, err_cap, r);
        video_source_close(out);
        return FRAMES_ERR_OPEN_FAILED;
    }
    r = avcodec_open2(out->decoder, codec, NULL);
    if (r < 0) {
        set_av_err(err_buf, err_cap, r);
        video_source_close(out);
        return FRAMES_ERR_OPEN_FAILED;
    }

    int geom_rc = display_geometry_of_stream(
        out->ictx, st, out->decoder->width, out->decoder->height, &out->geometry, out_bad_w, out_bad_h
    );
    if (geom_rc != FRAMES_OK) {
        set_err(err_buf, err_cap, "invalid video dimensions");
        video_source_close(out);
        return geom_rc;
    }

    out->time_base = st->time_base;
    int start_rc = extract_start_time_ticks(out->ictx, st, &out->stream_start_ticks);
    if (start_rc != FRAMES_OK) {
        set_err(err_buf, err_cap, "stream start time out of tick range");
        video_source_close(out);
        return start_rc;
    }
    return FRAMES_OK;
}

static int fill_probe_from_source(
    VideoSource *src,
    FramesProbeRaw *out_probe,
    uint8_t *codec_buf,
    size_t codec_cap,
    uint64_t *out_codec_len,
    uint8_t *err_buf,
    size_t err_cap
) {
    memset(out_probe, 0, sizeof(*out_probe));
    if (out_codec_len) *out_codec_len = 0;

    AVStream *st = src->ictx->streams[src->stream_index];
    uint32_t fps_num = 30u;
    uint32_t fps_den = 1u;
    extract_frame_rate(st, &fps_num, &fps_den);

    int64_t duration = 0;
    int dur_rc = extract_duration_ticks(src->ictx, st, fps_num, fps_den, &duration);
    if (dur_rc != FRAMES_OK) {
        set_err(err_buf, err_cap, "duration out of tick range");
        return dur_rc;
    }

    uint64_t frame_count = 0;
    if (st->nb_frames > 0) {
        frame_count = (uint64_t)st->nb_frames;
    } else {
        frame_count = count_video_packets(src->ictx, src->stream_index, duration, fps_num, fps_den);
    }

    uint32_t disp_w = 0;
    uint32_t disp_h = 0;
    display_geometry_size(src->geometry, &disp_w, &disp_h);

    enum AVPixelFormat pix_fmt = src->decoder->pix_fmt;
    out_probe->width = disp_w;
    out_probe->height = disp_h;
    out_probe->fps_num = fps_num;
    out_probe->fps_den = fps_den;
    out_probe->is_yuv420p = (pix_fmt == AV_PIX_FMT_YUV420P) ? 1u : 0u;
    out_probe->color_space = map_color_space(src->decoder->colorspace);
    out_probe->color_range = map_color_range(src->decoder->color_range, pix_fmt);
    out_probe->duration_ticks = duration;
    out_probe->frame_count = frame_count;

    const char *cname = avcodec_get_name(src->decoder->codec_id);
    if (cname && codec_buf && codec_cap > 0) {
        size_t clen = strlen(cname);
        size_t n = clen < codec_cap ? clen : codec_cap;
        memcpy(codec_buf, cname, n);
        if (out_codec_len) *out_codec_len = (uint64_t)n;
    }
    return FRAMES_OK;
}

// ---- FrameConverter (cached sws + orientation copy)

typedef struct FrameConverter {
    DisplayGeometry geometry;
    uint32_t default_space;
    uint32_t default_range;
    struct SwsContext *sws;
    AVFrame *scratch;
    enum AVPixelFormat cached_fmt;
    uint32_t cached_w;
    uint32_t cached_h;
} FrameConverter;

static void frame_converter_init(
    FrameConverter *conv, DisplayGeometry geometry, uint32_t default_space, uint32_t default_range
) {
    memset(conv, 0, sizeof(*conv));
    conv->geometry = geometry;
    conv->default_space = default_space;
    conv->default_range = default_range;
    conv->cached_fmt = AV_PIX_FMT_NONE;
}

static void frame_converter_destroy(FrameConverter *conv) {
    if (!conv) return;
    sws_freeContext(conv->sws);
    conv->sws = NULL;
    av_frame_free(&conv->scratch);
    conv->cached_fmt = AV_PIX_FMT_NONE;
    conv->cached_w = 0;
    conv->cached_h = 0;
}

static int frame_converter_scale(
    FrameConverter *conv,
    const AVFrame *av_frame,
    const AVFrame **out_pic,
    uint8_t *err_buf,
    size_t err_cap,
    uint32_t *out_bad_w,
    uint32_t *out_bad_h
) {
    enum AVPixelFormat src_fmt = (enum AVPixelFormat)av_frame->format;
    if (!av_frame->data[0] || src_fmt == AV_PIX_FMT_NONE) {
        set_err(err_buf, err_cap, "decoded frame has missing pixel data or format");
        return FRAMES_ERR_DECODE_FAILED;
    }
    int nplanes = av_pix_fmt_count_planes(src_fmt);
    if (nplanes <= 0 || nplanes > AV_NUM_DATA_POINTERS) {
        set_err(err_buf, err_cap, "unsupported decoded frame pixel format");
        return FRAMES_ERR_DECODE_FAILED;
    }
    for (int p = 0; p < nplanes; p++) {
        if (!av_frame->data[p]) {
            set_err(err_buf, err_cap, "decoded frame has missing plane data");
            return FRAMES_ERR_DECODE_FAILED;
        }
    }
    uint32_t src_w = (uint32_t)av_frame->width;
    uint32_t src_h = (uint32_t)av_frame->height;

    bool reusable = conv->sws != NULL && conv->scratch != NULL && conv->cached_fmt == src_fmt &&
                    conv->cached_w == src_w && conv->cached_h == src_h;
    if (!reusable) {
        sws_freeContext(conv->sws);
        conv->sws = NULL;
        av_frame_free(&conv->scratch);

        enum AVPixelFormat dst_fmt =
            is_full_range_format(src_fmt) ? AV_PIX_FMT_YUVJ420P : AV_PIX_FMT_YUV420P;
        conv->sws = sws_getContext(
            (int)src_w,
            (int)src_h,
            src_fmt,
            (int)conv->geometry.square_width,
            (int)conv->geometry.square_height,
            dst_fmt,
            SWS_BILINEAR,
            NULL,
            NULL,
            NULL
        );
        if (!conv->sws) {
            set_err(err_buf, err_cap, "swscale init failed");
            return FRAMES_ERR_DECODE_FAILED;
        }
        conv->scratch = av_frame_alloc();
        if (!conv->scratch) {
            sws_freeContext(conv->sws);
            conv->sws = NULL;
            set_err(err_buf, err_cap, "out of memory allocating scratch frame");
            return FRAMES_ERR_DECODE_FAILED;
        }
        conv->scratch->format = (int)dst_fmt;
        conv->scratch->width = (int)conv->geometry.square_width;
        conv->scratch->height = (int)conv->geometry.square_height;
        if (av_frame_get_buffer(conv->scratch, 32) < 0 || !conv->scratch->data[0] ||
            !conv->scratch->data[1] || !conv->scratch->data[2]) {
            av_frame_free(&conv->scratch);
            sws_freeContext(conv->sws);
            conv->sws = NULL;
            if (out_bad_w) *out_bad_w = conv->geometry.square_width;
            if (out_bad_h) *out_bad_h = conv->geometry.square_height;
            set_err(err_buf, err_cap, "FFmpeg could not allocate scaled frame buffer");
            return FRAMES_ERR_INVALID_DIMENSIONS;
        }
        conv->cached_fmt = src_fmt;
        conv->cached_w = src_w;
        conv->cached_h = src_h;
    }

    int scaled = sws_scale(
        conv->sws,
        (const uint8_t *const *)av_frame->data,
        av_frame->linesize,
        0,
        (int)src_h,
        conv->scratch->data,
        conv->scratch->linesize
    );
    if (scaled <= 0) {
        set_err(err_buf, err_cap, "swscale conversion failed");
        return FRAMES_ERR_DECODE_FAILED;
    }
    *out_pic = conv->scratch;
    return FRAMES_OK;
}

static int frame_converter_convert(
    FrameConverter *conv,
    const AVFrame *av_frame,
    int64_t pts_ticks,
    FramesFrameMeta *out_meta,
    uint8_t *y_buf,
    size_t y_cap,
    uint8_t *u_buf,
    size_t u_cap,
    uint8_t *v_buf,
    size_t v_cap,
    uint8_t *err_buf,
    size_t err_cap,
    uint32_t *out_bad_w,
    uint32_t *out_bad_h
) {
    if (!av_frame || av_frame->width <= 0 || av_frame->height <= 0 ||
        (uint32_t)av_frame->width > MAX_CANVAS_DIMENSION ||
        (uint32_t)av_frame->height > MAX_CANVAS_DIMENSION) {
        if (out_bad_w) *out_bad_w = (av_frame && av_frame->width > 0) ? (uint32_t)av_frame->width : 0u;
        if (out_bad_h) *out_bad_h = (av_frame && av_frame->height > 0) ? (uint32_t)av_frame->height : 0u;
        set_err(err_buf, err_cap, "invalid decoded frame dimensions");
        return FRAMES_ERR_INVALID_DIMENSIONS;
    }

    enum AVPixelFormat frame_fmt = (enum AVPixelFormat)av_frame->format;
    if (!av_frame->data[0] || frame_fmt == AV_PIX_FMT_NONE) {
        set_err(err_buf, err_cap, "decoded frame has missing pixel data or format");
        return FRAMES_ERR_DECODE_FAILED;
    }
    uint32_t color_space = (av_frame->colorspace == AVCOL_SPC_UNSPECIFIED)
                               ? conv->default_space
                               : map_color_space(av_frame->colorspace);
    uint32_t color_range = 0;
    if (av_frame->color_range == AVCOL_RANGE_UNSPECIFIED) {
        color_range = is_full_range_format(frame_fmt) ? FRAMES_CR_FULL : conv->default_range;
    } else {
        color_range = map_color_range(av_frame->color_range, frame_fmt);
    }

    uint32_t src_w = (uint32_t)av_frame->width;
    uint32_t src_h = (uint32_t)av_frame->height;
    bool is_planar_420 = (frame_fmt == AV_PIX_FMT_YUV420P || frame_fmt == AV_PIX_FMT_YUVJ420P);
    const AVFrame *picture = NULL;
    if (is_planar_420 && src_w == conv->geometry.square_width &&
        src_h == conv->geometry.square_height && av_frame->data[0] && av_frame->data[1] &&
        av_frame->data[2]) {
        picture = av_frame;
    } else {
        int rc = frame_converter_scale(
            conv, av_frame, &picture, err_buf, err_cap, out_bad_w, out_bad_h
        );
        if (rc != FRAMES_OK) return rc;
    }

    uint32_t disp_w = 0;
    uint32_t disp_h = 0;
    display_geometry_size(conv->geometry, &disp_w, &disp_h);
    size_t sq_w = (size_t)conv->geometry.square_width;
    size_t sq_h = (size_t)conv->geometry.square_height;
    size_t ch_w = (sq_w + 1u) / 2u;
    size_t ch_h = (sq_h + 1u) / 2u;
    size_t y_needed = (size_t)disp_w * (size_t)disp_h;
    size_t uv_w = ((size_t)disp_w + 1u) / 2u;
    size_t uv_h = ((size_t)disp_h + 1u) / 2u;
    size_t uv_needed = uv_w * uv_h;

    if (y_cap < y_needed || u_cap < uv_needed || v_cap < uv_needed) {
        set_err(err_buf, err_cap, "destination YUV420P plane buffers too small");
        return FRAMES_ERR_DECODE_FAILED;
    }

    int rc = copy_plane_oriented(
        picture->data[0],
        picture->linesize[0],
        sq_w,
        sq_h,
        conv->geometry.orientation,
        y_buf,
        y_needed,
        err_buf,
        err_cap
    );
    if (rc != FRAMES_OK) return rc;
    rc = copy_plane_oriented(
        picture->data[1],
        picture->linesize[1],
        ch_w,
        ch_h,
        conv->geometry.orientation,
        u_buf,
        uv_needed,
        err_buf,
        err_cap
    );
    if (rc != FRAMES_OK) return rc;
    rc = copy_plane_oriented(
        picture->data[2],
        picture->linesize[2],
        ch_w,
        ch_h,
        conv->geometry.orientation,
        v_buf,
        uv_needed,
        err_buf,
        err_cap
    );
    if (rc != FRAMES_OK) return rc;

    out_meta->seq = 0;
    out_meta->pts_ticks = pts_ticks;
    out_meta->width = disp_w;
    out_meta->height = disp_h;
    out_meta->y_stride = disp_w;
    out_meta->uv_stride = (uint32_t)uv_w;
    out_meta->color_space = color_space;
    out_meta->color_range = color_range;
    return FRAMES_OK;
}

// ---- Picture queue (growable ring buffer of DecodedPicture)

typedef struct DecodedPicture {
    int64_t pts;
    AVFrame *frame;
} DecodedPicture;

typedef struct PictureQueue {
    DecodedPicture *items;
    size_t head;
    size_t count;
    size_t cap;
} PictureQueue;

static void picture_free(DecodedPicture *p) {
    if (!p) return;
    av_frame_free(&p->frame);
    p->pts = 0;
}

static void picture_queue_clear(PictureQueue *q) {
    for (size_t i = 0; i < q->count; i++) {
        size_t idx = (q->head + i) % q->cap;
        picture_free(&q->items[idx]);
    }
    q->head = 0;
    q->count = 0;
}

static void picture_queue_destroy(PictureQueue *q) {
    picture_queue_clear(q);
    free(q->items);
    q->items = NULL;
    q->cap = 0;
}

static bool picture_queue_push(PictureQueue *q, DecodedPicture pic) {
    if (q->count == q->cap) {
        size_t new_cap = q->cap == 0 ? 8 : q->cap * 2;
        DecodedPicture *next = calloc(new_cap, sizeof(DecodedPicture));
        if (!next) return false;
        for (size_t i = 0; i < q->count; i++) {
            next[i] = q->items[(q->head + i) % q->cap];
        }
        free(q->items);
        q->items = next;
        q->head = 0;
        q->cap = new_cap;
    }
    size_t tail = (q->head + q->count) % q->cap;
    q->items[tail] = pic;
    q->count++;
    return true;
}

static DecodedPicture *picture_queue_front(PictureQueue *q) {
    if (q->count == 0) return NULL;
    return &q->items[q->head];
}

static bool picture_queue_pop(PictureQueue *q, DecodedPicture *out) {
    if (q->count == 0) return false;
    *out = q->items[q->head];
    q->items[q->head].frame = NULL;
    q->head = (q->head + 1) % q->cap;
    q->count--;
    return true;
}

// ---- Shared PTS computation & frame draining

static int compute_frame_pts_ticks(
    const AVFrame *frame,
    int64_t tb_num,
    int64_t tb_den,
    int64_t stream_start_ticks,
    bool has_previous,
    int64_t previous_pts,
    int64_t frame_step,
    int64_t *out_pts
) {
    int64_t raw_pts =
        frame->best_effort_timestamp != AV_NOPTS_VALUE ? frame->best_effort_timestamp : frame->pts;
    if (raw_pts != AV_NOPTS_VALUE && tb_num > 0 && tb_den > 0) {
        int64_t abs_pts = 0;
        int rc = ticks_from_time_base(raw_pts, tb_num, tb_den, &abs_pts);
        if (rc != FRAMES_OK) return rc;
        if (!ticks_checked_sub(abs_pts, stream_start_ticks, out_pts)) {
            return FRAMES_ERR_TIME_OVERFLOW;
        }
        return FRAMES_OK;
    }
    if (has_previous) {
        if (!ticks_checked_add(previous_pts, frame_step, out_pts)) {
            return FRAMES_ERR_TIME_OVERFLOW;
        }
        return FRAMES_OK;
    }
    *out_pts = 0;
    return FRAMES_OK;
}

static int seek_container(
    AVFormatContext *ictx,
    AVCodecContext *decoder,
    int64_t stream_start_ticks,
    int64_t clamped_target,
    uint8_t *err_buf,
    size_t err_cap
) {
    int64_t abs_target = 0;
    if (!ticks_checked_add(stream_start_ticks, clamped_target, &abs_target)) {
        set_err(err_buf, err_cap, "seek target overflow");
        return FRAMES_ERR_TIME_OVERFLOW;
    }
    int64_t seek_us = 0;
    int rc = ticks_to_time_base(abs_target, 1, AV_TIME_BASE, &seek_us);
    if (rc != FRAMES_OK) {
        set_err(err_buf, err_cap, "seek target conversion overflow");
        return rc;
    }
    int64_t start_us = 0;
    rc = ticks_to_time_base(stream_start_ticks, 1, AV_TIME_BASE, &start_us);
    if (rc != FRAMES_OK) {
        set_err(err_buf, err_cap, "stream start conversion overflow");
        return rc;
    }

    if (avformat_seek_file(ictx, -1, INT64_MIN, seek_us, seek_us, 0) < 0 &&
        avformat_seek_file(ictx, -1, INT64_MIN, start_us, start_us, 0) < 0 &&
        avformat_seek_file(ictx, -1, INT64_MIN, start_us, INT64_MAX, 0) < 0) {
        (void)avformat_seek_file(ictx, -1, INT64_MIN, 0, INT64_MAX, 0);
    }
    avcodec_flush_buffers(decoder);
    return FRAMES_OK;
}

static int drain_session_frames(
    AVCodecContext *decoder,
    int64_t tb_num,
    int64_t tb_den,
    int64_t stream_start_ticks,
    int64_t frame_step,
    int64_t target,
    DecodedPicture *current,
    PictureQueue *buffered_ahead,
    bool *has_last_pts,
    int64_t *last_decoded_pts,
    uint64_t *decoded_frame_count,
    bool draining_eof,
    bool *out_reached,
    uint8_t *err_buf,
    size_t err_cap
) {
    *out_reached = false;
    AVFrame *decoded = av_frame_alloc();
    if (!decoded) {
        set_err(err_buf, err_cap, "out of memory allocating AVFrame");
        return FRAMES_ERR_DECODE_FAILED;
    }

    while (avcodec_receive_frame(decoder, decoded) >= 0) {
        int64_t pts_ticks = 0;
        int rc = compute_frame_pts_ticks(
            decoded,
            tb_num,
            tb_den,
            stream_start_ticks,
            *has_last_pts,
            *last_decoded_pts,
            frame_step,
            &pts_ticks
        );
        if (rc != FRAMES_OK) {
            av_frame_free(&decoded);
            set_err(err_buf, err_cap, "frame PTS arithmetic overflow");
            return rc;
        }
        *has_last_pts = true;
        *last_decoded_pts = pts_ticks;
        (*decoded_frame_count)++;

        DecodedPicture pic = { .pts = pts_ticks, .frame = decoded };
        decoded = av_frame_alloc();
        if (!decoded) {
            picture_free(&pic);
            set_err(err_buf, err_cap, "out of memory allocating AVFrame");
            return FRAMES_ERR_DECODE_FAILED;
        }

        if (current->frame == NULL || pts_ticks <= target) {
            bool first_overshot = pts_ticks > target;
            picture_free(current);
            *current = pic;
            if (pts_ticks == target || first_overshot) {
                *out_reached = true;
                if (!draining_eof) break;
            }
        } else {
            if (!picture_queue_push(buffered_ahead, pic)) {
                picture_free(&pic);
                av_frame_free(&decoded);
                set_err(err_buf, err_cap, "out of memory buffering overshoot frame");
                return FRAMES_ERR_DECODE_FAILED;
            }
            *out_reached = true;
            if (!draining_eof) break;
        }
    }

    av_frame_free(&decoded);
    return FRAMES_OK;
}

// ---- Synchronous VideoDecoderSession

typedef struct VideoDecoderSession {
    VideoSource src;
    FramesProbeRaw probe;
    FrameConverter converter;
    AVPacket *pkt;
    DecodedPicture current;
    PictureQueue buffered_ahead;
    bool has_last_pts;
    int64_t last_decoded_pts;
    bool at_eof;
    uint64_t seek_count;
    uint64_t decoded_frame_count;
} VideoDecoderSession;

static void session_free(VideoDecoderSession *s) {
    if (!s) return;
    picture_free(&s->current);
    picture_queue_destroy(&s->buffered_ahead);
    av_packet_free(&s->pkt);
    frame_converter_destroy(&s->converter);
    video_source_close(&s->src);
    free(s);
}

int32_t frames_probe_video(
    const uint8_t *path_ptr,
    size_t path_len,
    FramesProbeRaw *out_probe,
    uint8_t *codec_buf,
    size_t codec_cap,
    uint64_t *out_codec_len,
    uint8_t *err_buf,
    size_t err_cap,
    int32_t *out_errno,
    uint32_t *out_bad_w,
    uint32_t *out_bad_h
) {
    char *path = NULL;
    int rc = validate_regular_media_file(path_ptr, path_len, &path, err_buf, err_cap, out_errno);
    if (rc != FRAMES_OK) return rc;

    VideoSource src;
    rc = video_source_open(path, &src, err_buf, err_cap, out_bad_w, out_bad_h);
    free(path);
    if (rc != FRAMES_OK) return rc;

    rc = fill_probe_from_source(&src, out_probe, codec_buf, codec_cap, out_codec_len, err_buf, err_cap);
    video_source_close(&src);
    return rc;
}

int32_t frames_session_open(
    const uint8_t *path_ptr,
    size_t path_len,
    uint64_t *out_handle,
    FramesProbeRaw *out_probe,
    uint8_t *codec_buf,
    size_t codec_cap,
    uint64_t *out_codec_len,
    uint8_t *err_buf,
    size_t err_cap,
    int32_t *out_errno,
    uint32_t *out_bad_w,
    uint32_t *out_bad_h
) {
    *out_handle = 0;
    char *path = NULL;
    int rc = validate_regular_media_file(path_ptr, path_len, &path, err_buf, err_cap, out_errno);
    if (rc != FRAMES_OK) return rc;

    // First probe (matches Rust `VideoDecoderSession::open` which runs `probe_video` then re-opens
    // cleanly so packet-count scanning does not leave the demuxer at EOF).
    VideoSource probe_src;
    rc = video_source_open(path, &probe_src, err_buf, err_cap, out_bad_w, out_bad_h);
    if (rc != FRAMES_OK) {
        free(path);
        return rc;
    }
    FramesProbeRaw probe_data;
    rc = fill_probe_from_source(
        &probe_src, &probe_data, codec_buf, codec_cap, out_codec_len, err_buf, err_cap
    );
    video_source_close(&probe_src);
    free(path);
    path = NULL;
    if (rc != FRAMES_OK) {
        return rc;
    }

    // Re-validate before the second open to close TOCTOU window (symlink/FIFO/type swap)
    // and ensure display dimensions match `probe_data`.
    rc = validate_regular_media_file(path_ptr, path_len, &path, err_buf, err_cap, out_errno);
    if (rc != FRAMES_OK) return rc;

    VideoDecoderSession *s = calloc(1, sizeof(VideoDecoderSession));
    if (!s) {
        free(path);
        set_err(err_buf, err_cap, "out of memory allocating decoder session");
        return FRAMES_ERR_OPEN_FAILED;
    }
    rc = video_source_open(path, &s->src, err_buf, err_cap, out_bad_w, out_bad_h);
    free(path);
    if (rc != FRAMES_OK) {
        free(s);
        return rc;
    }
    uint32_t reopened_w = 0;
    uint32_t reopened_h = 0;
    display_geometry_size(s->src.geometry, &reopened_w, &reopened_h);
    if (reopened_w != probe_data.width || reopened_h != probe_data.height) {
        session_free(s);
        set_err(err_buf, err_cap, "media file display dimensions changed between probe and open");
        return FRAMES_ERR_OPEN_FAILED;
    }
    s->pkt = av_packet_alloc();
    if (!s->pkt) {
        session_free(s);
        set_err(err_buf, err_cap, "out of memory allocating packet");
        return FRAMES_ERR_OPEN_FAILED;
    }
    s->probe = probe_data;
    frame_converter_init(
        &s->converter, s->src.geometry, probe_data.color_space, probe_data.color_range
    );
    *out_probe = probe_data;
    *out_handle = (uint64_t)(uintptr_t)s;
    return FRAMES_OK;
}

static int session_seek_and_reset(
    VideoDecoderSession *s, int64_t target, uint8_t *err_buf, size_t err_cap
) {
    int64_t clamped = target < 0 ? 0 : target;
    int rc = seek_container(
        s->src.ictx, s->src.decoder, s->src.stream_start_ticks, clamped, err_buf, err_cap
    );
    if (rc != FRAMES_OK) return rc;
    picture_free(&s->current);
    picture_queue_clear(&s->buffered_ahead);
    s->has_last_pts = false;
    s->last_decoded_pts = 0;
    s->at_eof = false;
    s->seek_count++;
    return FRAMES_OK;
}

static int session_decode_forward_to(
    VideoDecoderSession *s, int64_t target, uint8_t *err_buf, size_t err_cap
) {
    int64_t tb_num = s->src.time_base.num;
    int64_t tb_den = s->src.time_base.den;
    int64_t frame_step = frame_rate_step_or_default(s->probe.fps_num, s->probe.fps_den);

    bool reached = false;
    int rc = drain_session_frames(
        s->src.decoder,
        tb_num,
        tb_den,
        s->src.stream_start_ticks,
        frame_step,
        target,
        &s->current,
        &s->buffered_ahead,
        &s->has_last_pts,
        &s->last_decoded_pts,
        &s->decoded_frame_count,
        false,
        &reached,
        err_buf,
        err_cap
    );
    if (rc != FRAMES_OK || reached) return rc;

    int bad_reads = 0;
    for (;;) {
        int r = av_read_frame(s->src.ictx, s->pkt);
        if (r == AVERROR_INVALIDDATA) {
            if (++bad_reads >= MAX_CONSECUTIVE_INVALID_READS) break;
            continue;
        }
        if (r < 0) break;
        bad_reads = 0;

        if (s->pkt->stream_index != s->src.stream_index) {
            av_packet_unref(s->pkt);
            continue;
        }
        int sr = avcodec_send_packet(s->src.decoder, s->pkt);
        av_packet_unref(s->pkt);
        if (sr < 0) continue;

        rc = drain_session_frames(
            s->src.decoder,
            tb_num,
            tb_den,
            s->src.stream_start_ticks,
            frame_step,
            target,
            &s->current,
            &s->buffered_ahead,
            &s->has_last_pts,
            &s->last_decoded_pts,
            &s->decoded_frame_count,
            false,
            &reached,
            err_buf,
            err_cap
        );
        if (rc != FRAMES_OK) return rc;
        if (reached) break;
    }

    if (!reached && !s->at_eof) {
        (void)avcodec_send_packet(s->src.decoder, NULL);
        s->at_eof = true;
        bool ignored = false;
        rc = drain_session_frames(
            s->src.decoder,
            tb_num,
            tb_den,
            s->src.stream_start_ticks,
            frame_step,
            target,
            &s->current,
            &s->buffered_ahead,
            &s->has_last_pts,
            &s->last_decoded_pts,
            &s->decoded_frame_count,
            true,
            &ignored,
            err_buf,
            err_cap
        );
        if (rc != FRAMES_OK) return rc;
    }
    return FRAMES_OK;
}

int32_t frames_session_decode_at(
    uint64_t handle,
    int64_t target_ticks,
    FramesFrameMeta *out_meta,
    uint8_t *y_buf,
    size_t y_cap,
    uint8_t *u_buf,
    size_t u_cap,
    uint8_t *v_buf,
    size_t v_cap,
    uint8_t *err_buf,
    size_t err_cap,
    uint32_t *out_bad_w,
    uint32_t *out_bad_h
) {
    if (target_ticks < 0) {
        set_err(err_buf, err_cap, "seek timestamp cannot be negative");
        return FRAMES_ERR_SEEK_FAILED;
    }
    if (handle == 0) {
        set_err(err_buf, err_cap, "invalid decoder session handle");
        return FRAMES_ERR_DECODE_FAILED;
    }
    VideoDecoderSession *s = (VideoDecoderSession *)(uintptr_t)handle;
    const int64_t forward_window = FORWARD_DECODE_WINDOW_SECS * TICKS_PER_SECOND;

    bool needs_seek = false;
    if (s->current.frame != NULL) {
        if (target_ticks < s->current.pts) {
            needs_seek = true;
        } else {
            while (true) {
                DecodedPicture *front = picture_queue_front(&s->buffered_ahead);
                if (!front || front->pts > target_ticks) break;
                DecodedPicture next;
                if (picture_queue_pop(&s->buffered_ahead, &next)) {
                    picture_free(&s->current);
                    s->current = next;
                }
            }
            if (s->current.frame != NULL) {
                DecodedPicture *front = picture_queue_front(&s->buffered_ahead);
                if (s->current.pts == target_ticks || (front && front->pts > target_ticks) ||
                    s->at_eof) {
                    return frame_converter_convert(
                        &s->converter,
                        s->current.frame,
                        s->current.pts,
                        out_meta,
                        y_buf,
                        y_cap,
                        u_buf,
                        u_cap,
                        v_buf,
                        v_cap,
                        err_buf,
                        err_cap,
                        out_bad_w,
                        out_bad_h
                    );
                }
                i128 delta = (i128)target_ticks - (i128)s->current.pts;
                needs_seek = delta > (i128)forward_window;
            } else {
                needs_seek = true;
            }
        }
    } else {
        needs_seek = target_ticks > forward_window;
    }

    if (needs_seek) {
        int rc = session_seek_and_reset(s, target_ticks, err_buf, err_cap);
        if (rc != FRAMES_OK) return rc;
    }

    int rc = session_decode_forward_to(s, target_ticks, err_buf, err_cap);
    if (rc != FRAMES_OK) return rc;

    if (s->current.frame == NULL) {
        DecodedPicture first;
        if (picture_queue_pop(&s->buffered_ahead, &first)) {
            s->current = first;
        }
    }
    if (s->current.frame == NULL) {
        set_err(err_buf, err_cap, "stream produced no decodable video frames");
        return FRAMES_ERR_DECODE_FAILED;
    }
    return frame_converter_convert(
        &s->converter,
        s->current.frame,
        s->current.pts,
        out_meta,
        y_buf,
        y_cap,
        u_buf,
        u_cap,
        v_buf,
        v_cap,
        err_buf,
        err_cap,
        out_bad_w,
        out_bad_h
    );
}

uint64_t frames_session_seek_count(uint64_t handle) {
    if (handle == 0) return 0;
    return ((VideoDecoderSession *)(uintptr_t)handle)->seek_count;
}

uint64_t frames_session_decoded_frame_count(uint64_t handle) {
    if (handle == 0) return 0;
    return ((VideoDecoderSession *)(uintptr_t)handle)->decoded_frame_count;
}

void frames_session_destroy(uint64_t handle) {
    if (handle == 0) return;
    session_free((VideoDecoderSession *)(uintptr_t)handle);
}

// ---- Asynchronous Video Decoder with 3-buffer recycled FrameHandoff & coalesced SeekMailbox

enum DecodeReqKind {
    REQ_SEEK = 0,
    REQ_PLAYBACK = 1,
};

typedef struct HandoffSlot {
    FramesFrameMeta meta;
    uint8_t *y_plane;
    size_t y_cap;
    size_t y_len;
    uint8_t *u_plane;
    size_t u_cap;
    size_t u_len;
    uint8_t *v_plane;
    size_t v_cap;
    size_t v_len;
    struct HandoffSlot *next; // for pool list
} HandoffSlot;

static void handoff_slot_free(HandoffSlot *slot) {
    if (!slot) return;
    free(slot->y_plane);
    free(slot->u_plane);
    free(slot->v_plane);
    free(slot);
}

static bool handoff_slot_ensure_layout(HandoffSlot *slot, uint32_t w, uint32_t h) {
    size_t y_len = (size_t)w * (size_t)h;
    size_t uv_w = ((size_t)w + 1u) / 2u;
    size_t uv_h = ((size_t)h + 1u) / 2u;
    size_t uv_len = uv_w * uv_h;

    if (slot->y_cap < y_len) {
        uint8_t *ny = realloc(slot->y_plane, y_len);
        if (!ny) return false;
        slot->y_plane = ny;
        slot->y_cap = y_len;
    }
    if (slot->u_cap < uv_len) {
        uint8_t *nu = realloc(slot->u_plane, uv_len);
        if (!nu) return false;
        slot->u_plane = nu;
        slot->u_cap = uv_len;
    }
    if (slot->v_cap < uv_len) {
        uint8_t *nv = realloc(slot->v_plane, uv_len);
        if (!nv) return false;
        slot->v_plane = nv;
        slot->v_cap = uv_len;
    }
    slot->y_len = y_len;
    slot->u_len = uv_len;
    slot->v_len = uv_len;
    return true;
}

typedef struct AsyncVideoDecoder {
    char *path;
    FramesProbeRaw probe;
    zonda_thread_t thread;
    bool thread_started;

    // Mailbox state
    zonda_mutex_t mail_mu;
    zonda_cond_t mail_cv;
    bool has_pending;
    int64_t pending_target;
    enum DecodeReqKind pending_kind;
    uint64_t coalesced_seeks;
    bool in_flight;
    bool shutdown;
    bool has_last_error;
    char last_error[512];
    bool has_fatal_error;
    char fatal_error[512];
    uint64_t wake_count;

    // 3-buffer recycled FrameHandoff state
    zonda_mutex_t handoff_mu;
    uint64_t next_seq;
    HandoffSlot *latest;
    HandoffSlot *pool_head;
    size_t pool_len;
    uint64_t published_count;
    uint64_t overwritten_count;
    uint64_t recycled_count;
} AsyncVideoDecoder;

static HandoffSlot *handoff_checkout(AsyncVideoDecoder *a) {
    zonda_mutex_lock(&a->handoff_mu);
    HandoffSlot *slot = a->pool_head;
    if (slot) {
        a->pool_head = slot->next;
        slot->next = NULL;
        a->pool_len--;
        a->recycled_count++;
        zonda_mutex_unlock(&a->handoff_mu);
        return slot;
    }
    zonda_mutex_unlock(&a->handoff_mu);

    return calloc(1, sizeof(HandoffSlot));
}

static void handoff_return_slot(AsyncVideoDecoder *a, HandoffSlot *slot) {
    if (!slot) return;
    HandoffSlot *to_free = NULL;
    zonda_mutex_lock(&a->handoff_mu);
    if (a->pool_len < MAX_RECYCLED_BUFFERS) {
        slot->next = a->pool_head;
        a->pool_head = slot;
        a->pool_len++;
    } else {
        to_free = slot;
    }
    zonda_mutex_unlock(&a->handoff_mu);
    if (to_free) handoff_slot_free(to_free);
}

static void handoff_publish(AsyncVideoDecoder *a, HandoffSlot *slot) {
    zonda_mutex_lock(&a->handoff_mu);
    uint64_t seq = a->next_seq++;
    slot->meta.seq = seq;
    a->published_count++;
    HandoffSlot *prev = a->latest;
    a->latest = slot;
    if (prev) {
        a->overwritten_count++;
        if (a->pool_len < MAX_RECYCLED_BUFFERS) {
            prev->next = a->pool_head;
            a->pool_head = prev;
            a->pool_len++;
            prev = NULL;
        }
    }
    zonda_mutex_unlock(&a->handoff_mu);
    if (prev) handoff_slot_free(prev);
}

static bool async_has_pending_or_shutdown(AsyncVideoDecoder *a) {
    zonda_mutex_lock(&a->mail_mu);
    bool res = a->has_pending || a->shutdown;
    zonda_mutex_unlock(&a->mail_mu);
    return res;
}

static void async_set_error(AsyncVideoDecoder *a, const char *msg) {
    zonda_mutex_lock(&a->mail_mu);
    a->has_last_error = true;
    snprintf(a->last_error, sizeof(a->last_error), "%s", msg ? msg : "decode failed");
    a->wake_count++;
    zonda_cond_broadcast(&a->mail_cv);
    zonda_mutex_unlock(&a->mail_mu);
}

static void async_set_fatal_error(AsyncVideoDecoder *a, const char *msg) {
    zonda_mutex_lock(&a->mail_mu);
    if (!a->shutdown && !a->has_fatal_error) {
        a->has_fatal_error = true;
        snprintf(a->fatal_error, sizeof(a->fatal_error), "%s", msg ? msg : "fatal worker error");
        a->has_pending = false;
        a->in_flight = false;
        a->wake_count++;
        zonda_cond_broadcast(&a->mail_cv);
    }
    zonda_mutex_unlock(&a->mail_mu);
}

static void *async_worker_main(void *arg) {
    AsyncVideoDecoder *a = (AsyncVideoDecoder *)arg;
    uint8_t err_buf[512];
    err_buf[0] = '\0';

    char *validated_path = NULL;
    int rc = validate_regular_media_file(
        (const uint8_t *)a->path, strlen(a->path), &validated_path, err_buf, sizeof(err_buf), NULL
    );
    if (rc != FRAMES_OK) {
        async_set_fatal_error(a, (const char *)err_buf);
        return NULL;
    }

    VideoSource src;
    rc = video_source_open(validated_path, &src, err_buf, sizeof(err_buf), NULL, NULL);
    free(validated_path);
    if (rc != FRAMES_OK) {
        async_set_fatal_error(a, (const char *)err_buf);
        return NULL;
    }

    uint32_t reopened_w = 0;
    uint32_t reopened_h = 0;
    display_geometry_size(src.geometry, &reopened_w, &reopened_h);
    if (reopened_w != a->probe.width || reopened_h != a->probe.height) {
        video_source_close(&src);
        async_set_fatal_error(a, "media file display dimensions changed between probe and open");
        return NULL;
    }

    AVPacket *pkt = av_packet_alloc();
    if (!pkt) {
        video_source_close(&src);
        async_set_fatal_error(a, "out of memory allocating packet");
        return NULL;
    }

    FrameConverter converter;
    frame_converter_init(&converter, src.geometry, a->probe.color_space, a->probe.color_range);

    DecodedPicture current = { 0 };
    PictureQueue buffered_ahead = { 0 };
    bool has_last_pts = false;
    int64_t last_decoded_pts = 0;
    bool has_last_published_pts = false;
    int64_t last_published_pts = 0;
    bool at_eof = false;
    bool needs_resync = false;
    uint64_t decoded_frame_count = 0;

    const int64_t forward_window = FORWARD_DECODE_WINDOW_SECS * TICKS_PER_SECOND;
    const int64_t tb_num = src.time_base.num;
    const int64_t tb_den = src.time_base.den;
    const int64_t frame_step = frame_rate_step_or_default(a->probe.fps_num, a->probe.fps_den);

    for (;;) {
        int64_t target = 0;
        enum DecodeReqKind kind = REQ_SEEK;

        zonda_mutex_lock(&a->mail_mu);
        if (a->in_flight) {
            a->in_flight = false;
            zonda_cond_broadcast(&a->mail_cv);
        }
        while (!a->shutdown && !a->has_pending) {
            zonda_cond_wait(&a->mail_cv, &a->mail_mu);
        }
        if (a->shutdown) {
            zonda_mutex_unlock(&a->mail_mu);
            break;
        }
        target = a->pending_target;
        kind = a->pending_kind;
        a->has_pending = false;
        a->in_flight = true;
        a->has_last_error = false;
        a->last_error[0] = '\0';
        zonda_mutex_unlock(&a->mail_mu);

        int64_t clamped_target = target < 0 ? 0 : target;
        bool preempted = false;
        bool decode_ok = true;
        err_buf[0] = '\0';

        bool already_satisfied = false;
        bool needs_seek = false;
        if (needs_resync) {
            needs_seek = true;
        } else if (current.frame != NULL) {
            if (clamped_target < current.pts) {
                needs_seek = true;
            } else {
                while (true) {
                    DecodedPicture *front = picture_queue_front(&buffered_ahead);
                    if (!front || front->pts > clamped_target) break;
                    DecodedPicture next;
                    if (picture_queue_pop(&buffered_ahead, &next)) {
                        picture_free(&current);
                        current = next;
                    }
                }
                if (current.frame != NULL) {
                    DecodedPicture *front = picture_queue_front(&buffered_ahead);
                    if (current.pts == clamped_target ||
                        (front && front->pts > clamped_target) || at_eof) {
                        already_satisfied = true;
                    } else {
                        i128 delta = (i128)clamped_target - (i128)current.pts;
                        needs_seek = delta > (i128)forward_window;
                    }
                } else {
                    needs_seek = true;
                }
            }
        } else {
            needs_seek = clamped_target > forward_window;
        }

        if (!already_satisfied) {
            if (needs_seek) {
                rc = seek_container(
                    src.ictx, src.decoder, src.stream_start_ticks, clamped_target, err_buf, sizeof(err_buf)
                );
                if (rc != FRAMES_OK) {
                    decode_ok = false;
                } else {
                    picture_free(&current);
                    picture_queue_clear(&buffered_ahead);
                    has_last_pts = false;
                    last_decoded_pts = 0;
                    at_eof = false;
                    needs_resync = true;
                }
            }

            if (decode_ok) {
                bool reached = false;
                rc = drain_session_frames(
                    src.decoder,
                    tb_num,
                    tb_den,
                    src.stream_start_ticks,
                    frame_step,
                    clamped_target,
                    &current,
                    &buffered_ahead,
                    &has_last_pts,
                    &last_decoded_pts,
                    &decoded_frame_count,
                    false,
                    &reached,
                    err_buf,
                    sizeof(err_buf)
                );
                if (rc != FRAMES_OK) {
                    decode_ok = false;
                } else if (!reached) {
                    if (current.frame != NULL) needs_resync = false;
                    if (async_has_pending_or_shutdown(a)) {
                        preempted = true;
                    } else {
                        int bad_reads = 0;
                        for (;;) {
                            int r = av_read_frame(src.ictx, pkt);
                            if (r == AVERROR_INVALIDDATA) {
                                if (++bad_reads >= MAX_CONSECUTIVE_INVALID_READS) break;
                                if (async_has_pending_or_shutdown(a)) {
                                    preempted = true;
                                    break;
                                }
                                continue;
                            }
                            if (r < 0) break;
                            bad_reads = 0;

                            if (pkt->stream_index != src.stream_index) {
                                av_packet_unref(pkt);
                                if (async_has_pending_or_shutdown(a)) {
                                    preempted = true;
                                    break;
                                }
                                continue;
                            }
                            if (current.frame == NULL) needs_resync = true;
                            int sr = avcodec_send_packet(src.decoder, pkt);
                            av_packet_unref(pkt);
                            if (sr >= 0) {
                                rc = drain_session_frames(
                                    src.decoder,
                                    tb_num,
                                    tb_den,
                                    src.stream_start_ticks,
                                    frame_step,
                                    clamped_target,
                                    &current,
                                    &buffered_ahead,
                                    &has_last_pts,
                                    &last_decoded_pts,
                                    &decoded_frame_count,
                                    false,
                                    &reached,
                                    err_buf,
                                    sizeof(err_buf)
                                );
                                if (rc != FRAMES_OK) {
                                    decode_ok = false;
                                    break;
                                }
                                if (reached) break;
                            }
                            if (current.frame != NULL) needs_resync = false;
                            if (async_has_pending_or_shutdown(a)) {
                                preempted = true;
                                break;
                            }
                        }

                        if (decode_ok && !preempted && !reached && !at_eof &&
                            !async_has_pending_or_shutdown(a)) {
                            (void)avcodec_send_packet(src.decoder, NULL);
                            at_eof = true;
                            bool ignored = false;
                            rc = drain_session_frames(
                                src.decoder,
                                tb_num,
                                tb_den,
                                src.stream_start_ticks,
                                frame_step,
                                clamped_target,
                                &current,
                                &buffered_ahead,
                                &has_last_pts,
                                &last_decoded_pts,
                                &decoded_frame_count,
                                true,
                                &ignored,
                                err_buf,
                                sizeof(err_buf)
                            );
                            if (rc != FRAMES_OK) decode_ok = false;
                        }
                        if (current.frame != NULL) needs_resync = false;
                        if (decode_ok && async_has_pending_or_shutdown(a)) {
                            preempted = true;
                        }
                    }
                }
            }

            if (decode_ok && !preempted) {
                if (current.frame == NULL) {
                    DecodedPicture first;
                    if (picture_queue_pop(&buffered_ahead, &first)) {
                        current = first;
                    }
                }
                if (current.frame != NULL) {
                    needs_resync = false;
                } else {
                    needs_resync = true;
                    decode_ok = false;
                    set_err(err_buf, sizeof(err_buf), "stream produced no decodable video frames");
                }
            }
        }

        if (decode_ok && !preempted && current.frame != NULL) {
            bool suppress_dup = (kind == REQ_PLAYBACK) && has_last_published_pts &&
                                (last_published_pts == current.pts);
            if (!suppress_dup) {
                HandoffSlot *slot = handoff_checkout(a);
                uint32_t dw = 0, dh = 0;
                display_geometry_size(src.geometry, &dw, &dh);
                if (!slot || !handoff_slot_ensure_layout(slot, dw, dh)) {
                    handoff_slot_free(slot);
                    decode_ok = false;
                    set_err(err_buf, sizeof(err_buf), "out of memory allocating handoff planes");
                } else {
                    rc = frame_converter_convert(
                        &converter,
                        current.frame,
                        current.pts,
                        &slot->meta,
                        slot->y_plane,
                        slot->y_len,
                        slot->u_plane,
                        slot->u_len,
                        slot->v_plane,
                        slot->v_len,
                        err_buf,
                        sizeof(err_buf),
                        NULL,
                        NULL
                    );
                    if (rc != FRAMES_OK) {
                        handoff_slot_free(slot);
                        decode_ok = false;
                    } else {
                        handoff_publish(a, slot);
                        has_last_published_pts = true;
                        last_published_pts = current.pts;
                        zonda_mutex_lock(&a->mail_mu);
                        a->wake_count++;
                        zonda_cond_broadcast(&a->mail_cv);
                        zonda_mutex_unlock(&a->mail_mu);
                    }
                }
            }
        }

        if (!decode_ok) {
            picture_free(&current);
            picture_queue_clear(&buffered_ahead);
            has_last_pts = false;
            last_decoded_pts = 0;
            at_eof = false;
            needs_resync = true;
            has_last_published_pts = false;
            async_set_error(a, (const char *)err_buf);
        }
    }

    picture_free(&current);
    picture_queue_destroy(&buffered_ahead);
    av_packet_free(&pkt);
    frame_converter_destroy(&converter);
    video_source_close(&src);
    return NULL;
}

int32_t frames_async_open(
    const uint8_t *path_ptr,
    size_t path_len,
    uint64_t *out_handle,
    FramesProbeRaw *out_probe,
    uint8_t *codec_buf,
    size_t codec_cap,
    uint64_t *out_codec_len,
    uint8_t *err_buf,
    size_t err_cap,
    int32_t *out_errno,
    uint32_t *out_bad_w,
    uint32_t *out_bad_h
) {
    *out_handle = 0;
    char *path = NULL;
    int rc = validate_regular_media_file(path_ptr, path_len, &path, err_buf, err_cap, out_errno);
    if (rc != FRAMES_OK) return rc;

    VideoSource probe_src;
    rc = video_source_open(path, &probe_src, err_buf, err_cap, out_bad_w, out_bad_h);
    if (rc != FRAMES_OK) {
        free(path);
        return rc;
    }
    FramesProbeRaw probe_data;
    rc = fill_probe_from_source(
        &probe_src, &probe_data, codec_buf, codec_cap, out_codec_len, err_buf, err_cap
    );
    video_source_close(&probe_src);
    if (rc != FRAMES_OK) {
        free(path);
        return rc;
    }

    AsyncVideoDecoder *a = calloc(1, sizeof(AsyncVideoDecoder));
    if (!a) {
        free(path);
        set_err(err_buf, err_cap, "out of memory allocating async decoder");
        return FRAMES_ERR_OPEN_FAILED;
    }
    a->path = path;
    a->probe = probe_data;
    a->next_seq = 1;
    zonda_mutex_init(&a->mail_mu);
    zonda_cond_init(&a->mail_cv);
    zonda_mutex_init(&a->handoff_mu);

    int prc = zonda_thread_create(&a->thread, async_worker_main, a);
    if (prc != 0) {
        if (out_errno) *out_errno = prc;
        set_err(err_buf, err_cap, strerror(prc));
        zonda_mutex_destroy(&a->handoff_mu);
        zonda_cond_destroy(&a->mail_cv);
        zonda_mutex_destroy(&a->mail_mu);
        free(a->path);
        free(a);
        return FRAMES_ERR_IO;
    }
    a->thread_started = true;
    *out_probe = probe_data;
    *out_handle = (uint64_t)(uintptr_t)a;
    return FRAMES_OK;
}

static void async_request(AsyncVideoDecoder *a, int64_t target, enum DecodeReqKind kind) {
    zonda_mutex_lock(&a->mail_mu);
    if (a->has_fatal_error) {
        zonda_mutex_unlock(&a->mail_mu);
        return;
    }
    if (a->has_pending) {
        a->coalesced_seeks++;
    }
    enum DecodeReqKind eff = kind;
    if (a->has_pending && a->pending_kind == REQ_SEEK && kind == REQ_PLAYBACK) {
        eff = REQ_SEEK;
    }
    a->has_pending = true;
    a->pending_target = target;
    a->pending_kind = eff;
    a->has_last_error = false;
    a->last_error[0] = '\0';
    zonda_cond_broadcast(&a->mail_cv);
    zonda_mutex_unlock(&a->mail_mu);
}

void frames_async_request_seek(uint64_t handle, int64_t target_ticks) {
    if (handle == 0) return;
    async_request((AsyncVideoDecoder *)(uintptr_t)handle, target_ticks, REQ_SEEK);
}

void frames_async_request_frame(uint64_t handle, int64_t target_ticks) {
    if (handle == 0) return;
    async_request((AsyncVideoDecoder *)(uintptr_t)handle, target_ticks, REQ_PLAYBACK);
}

uint32_t frames_async_wait_settled(uint64_t handle, uint64_t timeout_ms) {
    if (handle == 0) return 1u;
    AsyncVideoDecoder *a = (AsyncVideoDecoder *)(uintptr_t)handle;

    uint64_t now = zonda_mono_ns();
    uint64_t deadline_ns = (timeout_ms > (UINT64_MAX - now) / 1000000ULL)
        ? UINT64_MAX
        : now + timeout_ms * 1000000ULL;

    zonda_mutex_lock(&a->mail_mu);
    uint32_t settled = 0;
    for (;;) {
        if (a->shutdown || a->has_fatal_error || (!a->has_pending && !a->in_flight)) {
            settled = 1u;
            break;
        }
        int r = zonda_cond_timedwait_until_ns(&a->mail_cv, &a->mail_mu, deadline_ns);
        if (r != 0 && r != EINTR) {
            settled = (a->shutdown || a->has_fatal_error || (!a->has_pending && !a->in_flight))
                          ? 1u
                          : 0u;
            break;
        }
    }
    zonda_mutex_unlock(&a->mail_mu);
    return settled;
}

uint32_t frames_async_try_take_newer(
    uint64_t handle,
    uint64_t uploaded_seq,
    FramesFrameMeta *out_meta,
    uint8_t *y_buf,
    size_t y_cap,
    uint8_t *u_buf,
    size_t u_cap,
    uint8_t *v_buf,
    size_t v_cap,
    uint64_t *out_slot_id
) {
    if (out_slot_id) *out_slot_id = 0;
    if (handle == 0 || !out_meta) return 0u;
    AsyncVideoDecoder *a = (AsyncVideoDecoder *)(uintptr_t)handle;

    zonda_mutex_lock(&a->handoff_mu);
    if (!a->latest || a->latest->meta.seq <= uploaded_seq) {
        zonda_mutex_unlock(&a->handoff_mu);
        return 0u;
    }
    HandoffSlot *slot = a->latest;
    if (y_cap < slot->y_len || u_cap < slot->u_len || v_cap < slot->v_len ||
        (slot->y_len > 0 && !y_buf) || (slot->u_len > 0 && !u_buf) ||
        (slot->v_len > 0 && !v_buf)) {
        zonda_mutex_unlock(&a->handoff_mu);
        return 0u;
    }
    a->latest = NULL;
    zonda_mutex_unlock(&a->handoff_mu);

    // Copy planes outside `handoff_mu` so the worker thread is never stalled on memcpy,
    // then immediately return `slot` to the bounded pool.
    *out_meta = slot->meta;
    if (slot->y_len > 0) memcpy(y_buf, slot->y_plane, slot->y_len);
    if (slot->u_len > 0) memcpy(u_buf, slot->u_plane, slot->u_len);
    if (slot->v_len > 0) memcpy(v_buf, slot->v_plane, slot->v_len);
    if (out_slot_id) *out_slot_id = slot->meta.seq;

    handoff_return_slot(a, slot);
    return 1u;
}

void frames_async_recycle(uint64_t handle, uint64_t slot_id) {
    // `frames_async_try_take_newer` copies planes into caller-owned buffers outside `handoff_mu`
    // and immediately returns the C-side slot to `pool_head` (bounded by `MAX_RECYCLED_BUFFERS`),
    // so `recycle` is a safe idempotent no-op kept for API compatibility.
    (void)handle;
    (void)slot_id;
}

void frames_async_stats(uint64_t handle, FramesHandoffStatsRaw *out_stats) {
    memset(out_stats, 0, sizeof(*out_stats));
    if (handle == 0) return;
    AsyncVideoDecoder *a = (AsyncVideoDecoder *)(uintptr_t)handle;
    zonda_mutex_lock(&a->handoff_mu);
    out_stats->published_count = a->published_count;
    out_stats->overwritten_count = a->overwritten_count;
    out_stats->recycled_count = a->recycled_count;
    out_stats->pool_len = (uint64_t)a->pool_len;
    zonda_mutex_unlock(&a->handoff_mu);
}

uint64_t frames_async_coalesced_seeks(uint64_t handle) {
    if (handle == 0) return 0;
    AsyncVideoDecoder *a = (AsyncVideoDecoder *)(uintptr_t)handle;
    zonda_mutex_lock(&a->mail_mu);
    uint64_t n = a->coalesced_seeks;
    zonda_mutex_unlock(&a->mail_mu);
    return n;
}

uint64_t frames_async_wake_count(uint64_t handle) {
    if (handle == 0) return 0;
    AsyncVideoDecoder *a = (AsyncVideoDecoder *)(uintptr_t)handle;
    zonda_mutex_lock(&a->mail_mu);
    uint64_t n = a->wake_count;
    zonda_mutex_unlock(&a->mail_mu);
    return n;
}

int64_t frames_async_last_error(uint64_t handle, uint8_t *err_buf, size_t err_cap) {
    if (handle == 0) return -1;
    AsyncVideoDecoder *a = (AsyncVideoDecoder *)(uintptr_t)handle;
    zonda_mutex_lock(&a->mail_mu);
    const char *msg = NULL;
    if (a->has_fatal_error) {
        msg = a->fatal_error;
    } else if (a->has_last_error) {
        msg = a->last_error;
    }
    int64_t out_len = -1;
    if (msg) {
        size_t len = strlen(msg);
        if (err_buf && err_cap > 0) {
            size_t n = len < err_cap ? len : err_cap;
            memcpy(err_buf, msg, n);
            out_len = (int64_t)n;
        } else {
            out_len = 0;
        }
    }
    zonda_mutex_unlock(&a->mail_mu);
    return out_len;
}

uint32_t frames_async_has_failed(uint64_t handle) {
    if (handle == 0) return 0u;
    AsyncVideoDecoder *a = (AsyncVideoDecoder *)(uintptr_t)handle;
    zonda_mutex_lock(&a->mail_mu);
    uint32_t res = a->has_fatal_error ? 1u : 0u;
    zonda_mutex_unlock(&a->mail_mu);
    return res;
}

void frames_async_destroy(uint64_t handle) {
    if (handle == 0) return;
    AsyncVideoDecoder *a = (AsyncVideoDecoder *)(uintptr_t)handle;

    zonda_mutex_lock(&a->mail_mu);
    a->shutdown = true;
    a->in_flight = false;
    zonda_cond_broadcast(&a->mail_cv);
    zonda_mutex_unlock(&a->mail_mu);

    if (a->thread_started) {
        zonda_thread_join(a->thread);
        a->thread_started = false;
    }

    handoff_slot_free(a->latest);
    a->latest = NULL;
    while (a->pool_head) {
        HandoffSlot *next = a->pool_head->next;
        handoff_slot_free(a->pool_head);
        a->pool_head = next;
    }

    zonda_mutex_destroy(&a->handoff_mu);
    zonda_cond_destroy(&a->mail_cv);
    zonda_mutex_destroy(&a->mail_mu);
    free(a->path);
    free(a);
}

// ---- Planar YUV420P -> RGBA8 conversion (exact match for `handoff.rs::to_rgba8`)

static float clamp01(float x) {
    if (x < 0.0f) return 0.0f;
    if (x > 1.0f) return 1.0f;
    return x;
}

int32_t frames_yuv420p_to_rgba8(
    uint32_t width,
    uint32_t height,
    uint32_t y_stride,
    uint32_t uv_stride,
    uint32_t color_space,
    uint32_t color_range,
    const uint8_t *y_ptr,
    size_t y_len,
    const uint8_t *u_ptr,
    size_t u_len,
    const uint8_t *v_ptr,
    size_t v_len,
    uint8_t *rgba_ptr,
    size_t rgba_len
) {
    if (width == 0 || height == 0 || width > MAX_CANVAS_DIMENSION ||
        height > MAX_CANVAS_DIMENSION) {
        return FRAMES_ERR_INVALID_DIMENSIONS;
    }
    size_t w = (size_t)width;
    size_t h = (size_t)height;
    size_t uv_w = (w + 1u) / 2u;
    size_t uv_h = (h + 1u) / 2u;
    size_t ys = (size_t)y_stride;
    size_t uvs = (size_t)uv_stride;
    if (ys < w || uvs < uv_w) return FRAMES_ERR_DECODE_FAILED;

    size_t min_y = (h - 1u) * ys + w;
    size_t min_uv = (uv_h - 1u) * uvs + uv_w;
    if (!y_ptr || !u_ptr || !v_ptr || !rgba_ptr) return FRAMES_ERR_DECODE_FAILED;
    if (y_len < min_y || u_len < min_uv || v_len < min_uv || rgba_len < w * h * 4u) {
        return FRAMES_ERR_DECODE_FAILED;
    }

    const bool full = (color_range == FRAMES_CR_FULL);
    const bool bt601 = (color_space == FRAMES_CS_BT601);

    for (size_t row = 0; row < h; row++) {
        const uint8_t *y_row = y_ptr + row * ys;
        const uint8_t *u_row = u_ptr + (row / 2u) * uvs;
        const uint8_t *v_row = v_ptr + (row / 2u) * uvs;
        uint8_t *dst = rgba_ptr + row * w * 4u;
        for (size_t col = 0; col < w; col++) {
            float y_raw = (float)y_row[col] / 255.0f;
            float u_raw = (float)u_row[col / 2u] / 255.0f;
            float v_raw = (float)v_row[col / 2u] / 255.0f;

            float y, cb, cr;
            if (full) {
                y = y_raw;
                cb = u_raw - 128.0f / 255.0f;
                cr = v_raw - 128.0f / 255.0f;
            } else {
                y = (y_raw - 16.0f / 255.0f) * (255.0f / 219.0f);
                cb = (u_raw - 128.0f / 255.0f) * (255.0f / 224.0f);
                cr = (v_raw - 128.0f / 255.0f) * (255.0f / 224.0f);
            }

            float r, g, b;
            if (bt601) {
                r = y + 1.402f * cr;
                g = y - 0.344136f * cb - 0.714136f * cr;
                b = y + 1.772f * cb;
            } else {
                r = y + 1.5748f * cr;
                g = y - 0.18732427f * cb - 0.46812427f * cr;
                b = y + 1.8556f * cb;
            }

            dst[col * 4u + 0u] = (uint8_t)roundf(clamp01(r) * 255.0f);
            dst[col * 4u + 1u] = (uint8_t)roundf(clamp01(g) * 255.0f);
            dst[col * 4u + 2u] = (uint8_t)roundf(clamp01(b) * 255.0f);
            dst[col * 4u + 3u] = 255u;
        }
    }
    return FRAMES_OK;
}

// Fast FNV-1a 64-bit hash for exact plane comparison against the Rust oracle.
uint64_t frames_hash_bytes(const uint8_t *ptr, size_t len) {
    uint64_t h = 0xcbf29ce484222325ULL;
    for (size_t i = 0; i < len; i++) {
        h ^= (uint64_t)ptr[i];
        h *= 0x100000001b3ULL;
    }
    return h;
}

// ---- Test helpers for translated unit & edge-case tests

// Mirrors `decode.rs::tests::solid_frame` + `converted` for unit tests.
// `pix_fmt_code`: 0=YUV420P, 1=YUVJ420P, 2=YUVJ422P, 3=YUVJ444P
int32_t frames_test_convert_solid(
    uint32_t pix_fmt_code,
    uint32_t src_w,
    uint32_t src_h,
    uint32_t coded_w,
    uint32_t coded_h,
    int32_t sar_num,
    int32_t sar_den,
    uint32_t default_range,
    uint8_t luma,
    FramesFrameMeta *out_meta,
    uint8_t *y_buf,
    size_t y_cap,
    uint8_t *u_buf,
    size_t u_cap,
    uint8_t *v_buf,
    size_t v_cap,
    uint32_t *out_bad_w,
    uint32_t *out_bad_h
) {
    ensure_ffmpeg_initialized();
    enum AVPixelFormat fmt = AV_PIX_FMT_YUV420P;
    if (pix_fmt_code == 1u) fmt = AV_PIX_FMT_YUVJ420P;
    else if (pix_fmt_code == 2u) fmt = AV_PIX_FMT_YUVJ422P;
    else if (pix_fmt_code == 3u) fmt = AV_PIX_FMT_YUVJ444P;

    Orientation upright = { false, false, false };
    DisplayGeometry geom;
    int rc = display_geometry_new(
        coded_w, coded_h, sar_num, sar_den, upright, &geom, out_bad_w, out_bad_h
    );
    if (rc != FRAMES_OK) return rc;

    AVFrame *f = av_frame_alloc();
    if (!f) return FRAMES_ERR_DECODE_FAILED;
    f->format = (int)fmt;
    f->width = (int)src_w;
    f->height = (int)src_h;
    if (av_frame_get_buffer(f, 32) < 0) {
        av_frame_free(&f);
        return FRAMES_ERR_DECODE_FAILED;
    }

    int ch_h = (fmt == AV_PIX_FMT_YUV420P || fmt == AV_PIX_FMT_YUVJ420P)
                   ? ((int)src_h + 1) / 2
                   : (int)src_h;
    for (int row = 0; row < (int)src_h; row++) {
        memset(f->data[0] + (ptrdiff_t)row * f->linesize[0], luma, (size_t)f->linesize[0]);
    }
    for (int row = 0; row < ch_h; row++) {
        memset(f->data[1] + (ptrdiff_t)row * f->linesize[1], 128, (size_t)f->linesize[1]);
        memset(f->data[2] + (ptrdiff_t)row * f->linesize[2], 128, (size_t)f->linesize[2]);
    }

    FrameConverter conv;
    frame_converter_init(&conv, geom, FRAMES_CS_BT709, default_range);
    uint8_t err_buf[256];
    err_buf[0] = '\0';
    rc = frame_converter_convert(
        &conv,
        f,
        0,
        out_meta,
        y_buf,
        y_cap,
        u_buf,
        u_cap,
        v_buf,
        v_cap,
        err_buf,
        sizeof(err_buf),
        out_bad_w,
        out_bad_h
    );
    frame_converter_destroy(&conv);
    av_frame_free(&f);
    return rc;
}

// Remuxes `src` into Matroska `dst` with a `+shift_secs` PTS/DTS offset, returning the verified
// stream start_time in ticks. Mirrors `decode_edge_cases.rs::decode_frame_at_adjusts_for_nonzero_stream_start_time_pts_offset`.
int32_t frames_test_make_shifted_mkv(
    const uint8_t *src_ptr,
    size_t src_len,
    const uint8_t *dst_ptr,
    size_t dst_len,
    int64_t shift_secs,
    int64_t *out_start_ticks
) {
    ensure_ffmpeg_initialized();
    *out_start_ticks = 0;
    char *src_path = dup_path_bytes(src_ptr, src_len);
    char *dst_path = dup_path_bytes(dst_ptr, dst_len);
    if (!src_path || !dst_path) {
        free(src_path);
        free(dst_path);
        return -1;
    }

    AVFormatContext *ictx = NULL;
    AVFormatContext *octx = NULL;
    AVPacket *pkt = NULL;
    int ret = -1;

    if (media_open(&ictx, src_path, NULL, 0) < 0) goto cleanup;
    int in_idx = best_video_stream(ictx);
    if (in_idx < 0) goto cleanup;

    AVStream *in_st = ictx->streams[in_idx];
    if (avformat_alloc_output_context2(&octx, NULL, "matroska", dst_path) < 0 || !octx) goto cleanup;
    AVStream *out_st = avformat_new_stream(octx, NULL);
    if (!out_st) goto cleanup;
    if (avcodec_parameters_copy(out_st->codecpar, in_st->codecpar) < 0) goto cleanup;
    out_st->codecpar->codec_tag = 0;

    if (!(octx->oformat->flags & AVFMT_NOFILE)) {
        if (avio_open(&octx->pb, dst_path, AVIO_FLAG_WRITE) < 0) goto cleanup;
    }
    if (avformat_write_header(octx, NULL) < 0) goto cleanup;

    AVRational in_tb = in_st->time_base;
    AVRational out_tb = out_st->time_base;
    int64_t denom = out_tb.num > 0 ? (int64_t)out_tb.num : 1LL;
    int64_t shift_units = (shift_secs * (int64_t)out_tb.den) / denom;

    pkt = av_packet_alloc();
    if (!pkt) goto cleanup;
    while (av_read_frame(ictx, pkt) >= 0) {
        if (pkt->stream_index == in_idx) {
            av_packet_rescale_ts(pkt, in_tb, out_tb);
            if (pkt->pts != AV_NOPTS_VALUE) pkt->pts += shift_units;
            if (pkt->dts != AV_NOPTS_VALUE) pkt->dts += shift_units;
            pkt->pos = -1;
            pkt->stream_index = 0;
            if (av_interleaved_write_frame(octx, pkt) < 0) {
                av_packet_unref(pkt);
                goto cleanup;
            }
        }
        av_packet_unref(pkt);
    }
    if (av_write_trailer(octx) < 0) goto cleanup;

    if (octx->pb) avio_closep(&octx->pb);
    avformat_free_context(octx);
    octx = NULL;
    avformat_close_input(&ictx);

    // Reopen and verify non-zero stream start_time.
    if (media_open(&ictx, dst_path, NULL, 0) < 0) goto cleanup;
    int vidx = best_video_stream(ictx);
    if (vidx < 0) goto cleanup;
    if (extract_start_time_ticks(ictx, ictx->streams[vidx], out_start_ticks) != FRAMES_OK) goto cleanup;
    ret = 0;

cleanup:
    av_packet_free(&pkt);
    if (octx) {
        if (octx->pb) avio_closep(&octx->pb);
        avformat_free_context(octx);
    }
    if (ictx) avformat_close_input(&ictx);
    free(src_path);
    free(dst_path);
    return ret;
}

// Encodes a synthetic H.264 MP4 of `total_frames` gradient frames for the >5s jump test in
// `encode_edge_cases.rs:219`.
int32_t frames_test_make_long_h264_mp4(
    const uint8_t *dst_ptr,
    size_t dst_len,
    uint32_t width,
    uint32_t height,
    uint32_t fps_num,
    uint32_t fps_den,
    uint64_t total_frames
) {
    ensure_ffmpeg_initialized();
    char *dst_path = dup_path_bytes(dst_ptr, dst_len);
    if (!dst_path) return -1;

    AVFormatContext *octx = NULL;
    AVCodecContext *ectx = NULL;
    AVFrame *frame = NULL;
    AVPacket *pkt = NULL;
    int ret = -1;

    if (avformat_alloc_output_context2(&octx, NULL, "mp4", dst_path) < 0 || !octx) goto cleanup;

    const AVCodec *cands[6];
    size_t cand_count = 0;
    const AVCodec *probe_list[] = {
        avcodec_find_encoder_by_name("libx264"),
        avcodec_find_encoder_by_name("libopenh264"),
#if defined(__APPLE__)
        avcodec_find_encoder_by_name("h264_videotoolbox"),
#elif defined(_WIN32)
        avcodec_find_encoder_by_name("h264_mf"),
#endif
        avcodec_find_encoder(AV_CODEC_ID_H264),
    };
    for (size_t i = 0; i < sizeof(probe_list) / sizeof(probe_list[0]); i++) {
        const AVCodec *cand = probe_list[i];
        if (!cand) continue;
        bool dup = false;
        for (size_t j = 0; j < cand_count; j++) {
            if (cands[j] == cand || strcmp(cands[j]->name, cand->name) == 0) {
                dup = true;
                break;
            }
        }
        if (!dup && cand_count < sizeof(cands) / sizeof(cands[0])) {
            cands[cand_count++] = cand;
        }
    }
    if (cand_count == 0) goto cleanup;

    const AVCodec *enc = NULL;
    for (size_t i = 0; i < cand_count; i++) {
        const AVCodec *cand = cands[i];
        AVCodecContext *try_ctx = avcodec_alloc_context3(cand);
        if (!try_ctx) goto cleanup;
        try_ctx->width = (int)width;
        try_ctx->height = (int)height;
        try_ctx->pix_fmt = AV_PIX_FMT_YUV420P;
        try_ctx->time_base = (AVRational){ (int)fps_den, (int)fps_num };
        try_ctx->framerate = (AVRational){ (int)fps_num, (int)fps_den };
        try_ctx->gop_size = (int)fps_num;
        try_ctx->max_b_frames = 0;
        try_ctx->colorspace = AVCOL_SPC_BT709;
        try_ctx->color_range = AVCOL_RANGE_MPEG;
        if (octx->oformat->flags & AVFMT_GLOBALHEADER) {
            try_ctx->flags |= AV_CODEC_FLAG_GLOBAL_HEADER;
        }

        AVDictionary *opts = NULL;
        if (strcmp(cand->name, "libx264") == 0) {
            av_dict_set(&opts, "preset", "ultrafast", 0);
            av_dict_set(&opts, "crf", "23", 0);
        } else {
            try_ctx->bit_rate = 2000000;
            if (strcmp(cand->name, "libopenh264") == 0) {
                av_dict_set(&opts, "allow_skip_frames", "0", 0);
            }
        }
        int or = avcodec_open2(try_ctx, cand, &opts);
        av_dict_free(&opts);
        if (or >= 0) {
            enc = cand;
            ectx = try_ctx;
            break;
        }
        avcodec_free_context(&try_ctx);
    }
    if (!enc || !ectx) goto cleanup;

    AVStream *st = avformat_new_stream(octx, enc);
    if (!st) goto cleanup;

    if (avcodec_parameters_from_context(st->codecpar, ectx) < 0) goto cleanup;
    st->time_base = ectx->time_base;
    st->avg_frame_rate = ectx->framerate;

    if (!(octx->oformat->flags & AVFMT_NOFILE)) {
        if (avio_open(&octx->pb, dst_path, AVIO_FLAG_WRITE) < 0) goto cleanup;
    }
    if (avformat_write_header(octx, NULL) < 0) goto cleanup;

    frame = av_frame_alloc();
    pkt = av_packet_alloc();
    if (!frame || !pkt) goto cleanup;
    frame->format = AV_PIX_FMT_YUV420P;
    frame->width = (int)width;
    frame->height = (int)height;
    if (av_frame_get_buffer(frame, 32) < 0) goto cleanup;

    for (uint64_t idx = 0; idx < total_frames; idx++) {
        if (av_frame_make_writable(frame) < 0) goto cleanup;
        uint8_t yv = (uint8_t)(20u + (idx * 7u) % 210u);
        uint8_t uv = (uint8_t)(60u + (idx * 3u) % 130u);
        uint8_t vv = (uint8_t)(200u - (idx * 5u) % 130u);
        for (uint32_t y = 0; y < height; y++) {
            memset(frame->data[0] + (ptrdiff_t)y * frame->linesize[0], yv, width);
        }
        for (uint32_t y = 0; y < height / 2u; y++) {
            memset(frame->data[1] + (ptrdiff_t)y * frame->linesize[1], uv, width / 2u);
            memset(frame->data[2] + (ptrdiff_t)y * frame->linesize[2], vv, width / 2u);
        }
        frame->pts = (int64_t)idx;
        if (avcodec_send_frame(ectx, frame) < 0) goto cleanup;
        while (avcodec_receive_packet(ectx, pkt) >= 0) {
            av_packet_rescale_ts(pkt, ectx->time_base, st->time_base);
            pkt->stream_index = st->index;
            if (av_interleaved_write_frame(octx, pkt) < 0) {
                av_packet_unref(pkt);
                goto cleanup;
            }
            av_packet_unref(pkt);
        }
    }

    if (avcodec_send_frame(ectx, NULL) < 0) goto cleanup;
    while (avcodec_receive_packet(ectx, pkt) >= 0) {
        av_packet_rescale_ts(pkt, ectx->time_base, st->time_base);
        pkt->stream_index = st->index;
        if (av_interleaved_write_frame(octx, pkt) < 0) {
            av_packet_unref(pkt);
            goto cleanup;
        }
        av_packet_unref(pkt);
    }
    if (av_write_trailer(octx) < 0) goto cleanup;
    ret = 0;

cleanup:
    av_packet_free(&pkt);
    av_frame_free(&frame);
    avcodec_free_context(&ectx);
    if (octx) {
        if (octx->pb) avio_closep(&octx->pb);
        avformat_free_context(octx);
    }
    free(dst_path);
    return ret;
}

// Copies `src` to `dst` with every packet whose PTS >= `from_sec` filled with 0xFF.
// Mirrors `acceptance_media_orientation_and_cover_art.rs::write_with_undecodable_tail`.
int32_t frames_test_corrupt_tail_from_sec(
    const uint8_t *src_ptr,
    size_t src_len,
    const uint8_t *dst_ptr,
    size_t dst_len,
    int64_t from_sec,
    uint32_t *out_patched
) {
    ensure_ffmpeg_initialized();
    *out_patched = 0;
    char *src_path = dup_path_bytes(src_ptr, src_len);
    char *dst_path = dup_path_bytes(dst_ptr, dst_len);
    if (!src_path || !dst_path) {
        free(src_path);
        free(dst_path);
        return -1;
    }

    FILE *rf = zonda_fopen_utf8(src_path, "rb");
    if (!rf) {
        free(src_path);
        free(dst_path);
        return -1;
    }
    fseek(rf, 0, SEEK_END);
    long fsize = ftell(rf);
    fseek(rf, 0, SEEK_SET);
    if (fsize <= 0) {
        fclose(rf);
        free(src_path);
        free(dst_path);
        return -1;
    }
    uint8_t *bytes = malloc((size_t)fsize);
    if (!bytes || fread(bytes, 1, (size_t)fsize, rf) != (size_t)fsize) {
        free(bytes);
        fclose(rf);
        free(src_path);
        free(dst_path);
        return -1;
    }
    fclose(rf);

    AVFormatContext *ictx = NULL;
    AVPacket *pkt = NULL;
    int ret = -1;
    uint32_t patched = 0;

    if (media_open(&ictx, src_path, NULL, 0) < 0) goto cleanup;
    pkt = av_packet_alloc();
    if (!pkt) goto cleanup;

    while (av_read_frame(ictx, pkt) >= 0) {
        AVStream *st = ictx->streams[pkt->stream_index];
        if (pkt->pts != AV_NOPTS_VALUE && pkt->pos >= 0 && pkt->size > 0) {
            i128 lhs = (i128)pkt->pts * (i128)st->time_base.num;
            i128 rhs = (i128)from_sec * (i128)st->time_base.den;
            if (lhs >= rhs) {
                size_t start = (size_t)pkt->pos;
                size_t sz = (size_t)pkt->size;
                if (start + sz <= (size_t)fsize) {
                    memset(bytes + start, 0xFF, sz);
                    patched++;
                }
            }
        }
        av_packet_unref(pkt);
    }

    FILE *wf = zonda_fopen_utf8(dst_path, "wb");
    if (!wf) goto cleanup;
    bool wrote = fwrite(bytes, 1, (size_t)fsize, wf) == (size_t)fsize;
    fclose(wf);
    if (!wrote) goto cleanup;
    *out_patched = patched;
    ret = 0;

cleanup:
    av_packet_free(&pkt);
    if (ictx) avformat_close_input(&ictx);
    free(bytes);
    free(src_path);
    free(dst_path);
    return ret;
}

int32_t frames_test_symlink(
    const uint8_t *target_ptr, size_t target_len, const uint8_t *link_ptr, size_t link_len
) {
    char *t = dup_path_bytes(target_ptr, target_len);
    char *l = dup_path_bytes(link_ptr, link_len);
    if (!t || !l) {
        free(t);
        free(l);
        return -1;
    }
    int r = zonda_symlink_utf8(t, l);
    free(t);
    free(l);
    return r == 0 ? 0 : -1;
}

int64_t frames_test_realpath(
    const uint8_t *path_ptr, size_t path_len, uint8_t *out_buf, size_t out_cap
) {
    char *p = dup_path_bytes(path_ptr, path_len);
    if (!p) return -1;
    char *resolved = zonda_realpath_utf8(p);
    free(p);
    if (!resolved) return -1;
    size_t n = strlen(resolved);
    if (n > out_cap) {
        free(resolved);
        return -1;
    }
    memcpy(out_buf, resolved, n);
    free(resolved);
    return (int64_t)n;
}

static size_t copy_cstr_bounded(const char *src, uint8_t *dst, size_t cap, bool *truncated) {
    if (!src || !dst || cap == 0) return 0;
    size_t n = strlen(src);
    if (n > cap) {
        if (truncated) *truncated = true;
        n = cap;
    }
    memcpy(dst, src, n);
    return n;
}

void frames_ffmpeg_runtime_info(
    uint8_t *version_buf, size_t version_cap, size_t *out_version_len,
    uint8_t *license_buf, size_t license_cap, size_t *out_license_len,
    uint8_t *config_buf, size_t config_cap, size_t *out_config_len,
    uint32_t *out_flags
) {
    bool truncated = false;
    if (out_version_len) {
        *out_version_len = copy_cstr_bounded(av_version_info(), version_buf, version_cap, &truncated);
    }
    if (out_license_len) {
        *out_license_len = copy_cstr_bounded(avutil_license(), license_buf, license_cap, &truncated);
    }
    if (out_config_len) {
        *out_config_len = copy_cstr_bounded(avutil_configuration(), config_buf, config_cap, &truncated);
    }
    uint32_t flags = 0;
    if (avcodec_find_decoder(AV_CODEC_ID_H264) != NULL) flags |= 1u;
    if (avcodec_find_encoder_by_name("libx264") != NULL) flags |= 2u;
    if (avcodec_find_encoder_by_name("libx264") != NULL
        || avcodec_find_encoder_by_name("libopenh264") != NULL
        || avcodec_find_encoder(AV_CODEC_ID_H264) != NULL) {
        flags |= 4u;
    }
    if (avcodec_find_encoder_by_name("aac") != NULL
        || avcodec_find_encoder_by_name("libfdk_aac") != NULL
        || avcodec_find_encoder(AV_CODEC_ID_AAC) != NULL) {
        flags |= 8u;
    }
    if (truncated) flags |= 16u;
    if (out_flags) *out_flags = flags;
}
