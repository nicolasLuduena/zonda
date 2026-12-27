// C23 FFmpeg probing, 16 kHz mono WAV extraction, SHA-256, and atomic staging for
// `media_import`, ported from `crates/zonda-media/src/{decode,audio,audio_extract,import}.rs`
// and `crates/zonda-doc/src/media.rs`.
#include "../platform_compat.h"

#include <ctype.h>
#include <errno.h>
#include <limits.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdckdint.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include <libavcodec/avcodec.h>
#include <libavformat/avformat.h>
#include <libavutil/channel_layout.h>
#include <libavutil/error.h>
#include <libavutil/frame.h>
#include <libavutil/log.h>
#include <libavutil/pixfmt.h>
#include <libavutil/rational.h>
#include <libavutil/samplefmt.h>
#include <libswresample/swresample.h>

#include "../media_open/media_open.h"

// Status codes returned to Blood.
enum M2Status {
    M2_OK = 0,
    M2_ERR_OPEN_FAILED = 1,
    M2_ERR_NO_VIDEO_STREAM = 2,
    M2_ERR_NO_AUDIO_STREAM = 3,
    M2_ERR_DECODE_FAILED = 4,
    M2_ERR_UNSUPPORTED_FORMAT = 5,
    M2_ERR_AUDIO_LIMIT_EXCEEDED = 6,
    M2_ERR_PATH_TRAVERSAL = 7,
    M2_ERR_NOT_A_DIRECTORY = 8,
    M2_ERR_INVALID_FIELD = 9,
    M2_ERR_CHECKSUM_MISMATCH = 10,
    M2_ERR_IO = 11,
    M2_ERR_FFMPEG_INIT = 12,
    M2_REFLINK_UNSUPPORTED = 13,
    M2_ERR_HASH_IO = 14, // reading a file in `assets/`, which is an error of zonda-doc in Rust
};

// Video probe field indices in the int64_t[25] output buffer.
enum M2VideoField {
    M2_VF_CODED_WIDTH = 0,
    M2_VF_CODED_HEIGHT = 1,
    M2_VF_SAR_NUM = 2,
    M2_VF_SAR_DEN = 3,
    M2_VF_HAS_MATRIX = 4,
    M2_VF_AVG_FPS_NUM = 5,
    M2_VF_AVG_FPS_DEN = 6,
    M2_VF_R_FPS_NUM = 7,
    M2_VF_R_FPS_DEN = 8,
    M2_VF_TB_NUM = 9,
    M2_VF_TB_DEN = 10,
    M2_VF_HAS_START_TIME = 11,
    M2_VF_START_TIME = 12,
    M2_VF_HAS_CONTAINER_START = 13,
    M2_VF_CONTAINER_START = 14,
    M2_VF_STREAM_DURATION = 15,
    M2_VF_CONTAINER_DURATION = 16,
    M2_VF_STREAM_FRAMES = 17,
    M2_VF_PACKET_COUNT = 18,
    M2_VF_IS_YUV420P = 19,
    M2_VF_COLOR_SPACE = 20, // 0 = Bt709, 1 = Bt601
    M2_VF_COLOR_RANGE = 21, // 0 = Limited, 1 = Full
    M2_VF_FLAGS = 22,       // bit 0: has_cover_art, bit 1: has_audio
    M2_VF_AUDIO_CHANNELS = 23,
    M2_VF_AUDIO_SAMPLE_RATE = 24,
    M2_VF_COUNT = 25,
};

// Audio probe field indices in the int64_t[16] output buffer.
enum M2AudioField {
    M2_AF_SAMPLE_RATE = 0,
    M2_AF_CHANNELS = 1,
    M2_AF_BIT_RATE = 2,
    M2_AF_TB_NUM = 3,
    M2_AF_TB_DEN = 4,
    M2_AF_STREAM_DURATION = 5,
    M2_AF_CONTAINER_DURATION = 6,
    M2_AF_PACKET_SPAN = 7,
    M2_AF_HAS_COVER_ART = 8,
    M2_AF_COUNT = 9,
};

static const uint32_t M2_WHISPER_SAMPLE_RATE = 16000;
static const uint16_t M2_WHISPER_CHANNELS = 1;
static const uint64_t M2_MAX_PROBE_PACKETS = 1000000ULL;
static const size_t M2_WAV_HEADER_BYTES = 44;

static atomic_bool g_ffmpeg_init = false;
static atomic_uint_fast64_t g_import_temp_counter = 0;
static atomic_uint_fast64_t g_audio_temp_counter = 0;

// Thread-local fault injection for deterministic mid-write ENOSPC tests (-1 = disabled).
static _Thread_local int64_t g_test_fail_after_bytes = -1;
static _Thread_local int64_t g_test_written_bytes = 0;

void m2_test_set_fail_after_bytes(int64_t limit) {
    g_test_fail_after_bytes = limit;
    g_test_written_bytes = 0;
}

// Fault injection for the crash tests of asset staging. Every operation that changes the disk
// (plus reading the source) is one step. The tests of this package count the steps of the engine's
// own file writes with the same counter through `m2_test_fault_point`.
enum M2FaultOp {
    M2_OP_MKDIR = 1,
    M2_OP_CREATE = 2,
    M2_OP_READ = 3,
    M2_OP_WRITE = 4,
    M2_OP_FSYNC = 5,
    M2_OP_CLOSE = 6,
    M2_OP_REFLINK = 7,
    M2_OP_LINK = 8,
    M2_OP_UNLINK = 9,
    M2_OP_RENAME = 10,
};

enum M2FaultMode {
    M2_FAULT_OFF = 0,     // count the steps only
    M2_FAULT_ONCE = 1,    // step `at` fails with `err`; clean-up works
    M2_FAULT_CRASH = 2,   // from step `at` on nothing reaches the disk, as after a SIGKILL
    M2_FAULT_CORRUPT = 3, // if step `at` is a write, it stores a wrong byte and reports success
};

static _Thread_local struct {
    int64_t at;
    int32_t mode;
    int32_t err;
    int64_t count;
    int32_t fired_op;
} g_fault;

void m2_test_set_fault(int64_t at, int32_t mode, int32_t err) {
    g_fault.at = at;
    g_fault.mode = mode;
    g_fault.err = err;
    g_fault.count = 0;
    g_fault.fired_op = 0;
}

int32_t m2_test_fault_fired_op(void) {
    return g_fault.fired_op;
}

// Counts one step and returns the errno it has to fail with, or 0.
int32_t m2_test_fault_point(int32_t op) {
    if (g_fault.at == 0) return 0;
    g_fault.count++;
    if (g_fault.count == g_fault.at) g_fault.fired_op = op;
    if (g_fault.mode == M2_FAULT_ONCE && g_fault.count == g_fault.at) return g_fault.err;
    if (g_fault.mode == M2_FAULT_CRASH && g_fault.count >= g_fault.at) return g_fault.err;
    return 0;
}

static bool fault_stops(int32_t op) {
    int32_t e = m2_test_fault_point(op);
    if (e == 0) return false;
    errno = e;
    return true;
}

static int step_mkdir(const char *path) {
    return fault_stops(M2_OP_MKDIR) ? -1 : zonda_mkdir_utf8(path, 0777);
}

static zonda_fd_t step_create(const char *path) {
    if (fault_stops(M2_OP_CREATE)) return ZONDA_INVALID_FD;
    return zonda_create_excl_nofollow(path, false, 0666);
}

static int64_t step_read(zonda_fd_t fd, void *buf, size_t len) {
    return fault_stops(M2_OP_READ) ? -1 : zonda_read_fd(fd, buf, len);
}

static int step_fsync(zonda_fd_t fd) {
    return fault_stops(M2_OP_FSYNC) ? -1 : zonda_fsync(fd);
}

static int step_close(zonda_fd_t fd) {
    bool stop = fault_stops(M2_OP_CLOSE);
    int e = errno;
    int rc = zonda_close_fd(fd);
    if (!stop) return rc;
    errno = e;
    return -1;
}

static int step_reflink(zonda_fd_t dst_fd, zonda_fd_t src_fd, const char *dst_path) {
    return fault_stops(M2_OP_REFLINK) ? -1 : zonda_reflink(dst_fd, src_fd, dst_path);
}

static int step_link(const char *from, const char *to) {
    return fault_stops(M2_OP_LINK) ? -1 : zonda_link_utf8(from, to);
}

static void step_unlink(const char *path) {
    if (!fault_stops(M2_OP_UNLINK)) (void)zonda_unlink_utf8(path);
}

// Renames without replacing. A filesystem that has no such rename gets a plain one, after a look at
// the target, as in Rust.
static int step_rename_new(const char *from, const char *to) {
    if (fault_stops(M2_OP_RENAME)) return -1;
    return zonda_rename_noreplace(from, to);
}

static int64_t sat_add_i64(int64_t a, int64_t b) {
    int64_t out = 0;
    if (ckd_add(&out, a, b)) {
        return (b >= 0) ? INT64_MAX : INT64_MIN;
    }
    return out;
}

static int64_t sat_sub_i64(int64_t a, int64_t b) {
    int64_t out = 0;
    if (ckd_sub(&out, a, b)) {
        return (b < 0) ? INT64_MAX : INT64_MIN;
    }
    return out;
}

static void ensure_ffmpeg_init(void) {
    if (!atomic_load_explicit(&g_ffmpeg_init, memory_order_acquire)) {
        av_log_set_level(AV_LOG_QUIET);
        atomic_store_explicit(&g_ffmpeg_init, true, memory_order_release);
    }
}

static void set_err(char *buf, size_t cap, const char *msg) {
    if (!buf || cap == 0) return;
    if (!msg) {
        buf[0] = '\0';
        return;
    }
    snprintf(buf, cap, "%s", msg);
}

static void format_av_err(int errnum, char *out, size_t cap) {
    if (av_strerror(errnum, out, cap) != 0) {
        snprintf(out, cap, "FFmpeg error %d", errnum);
    }
}

static char *dup_slice(const uint8_t *ptr, size_t len) {
    char *s = malloc(len + 1);
    if (!s) return NULL;
    if (len > 0 && ptr) memcpy(s, ptr, len);
    s[len] = '\0';
    return s;
}

static bool has_forbidden_path_bytes_or_parent(const uint8_t *bytes, size_t len) {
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

static bool path_is_within(const char *path, const char *root) {
    return zonda_path_is_within(path, root);
}

static char *path_join2(const char *a, const char *b) {
    return zonda_path_join2(a, b);
}

static char *path_parent(const char *p) {
    char *parent = zonda_path_parent(p);
    return parent ? parent : zonda_strdup(".");
}

static int mkdir_p(const char *dir, int32_t *out_errno) {
    if (!dir || dir[0] == '\0') {
        if (out_errno) *out_errno = EINVAL;
        return -1;
    }
    char *copy = zonda_strdup(dir);
    if (!copy) {
        if (out_errno) *out_errno = ENOMEM;
        return -1;
    }
    size_t len = strlen(copy);
    size_t rlen = zonda_path_root_len(copy);
    while (len > rlen && zonda_is_sep(copy[len - 1])) {
        copy[--len] = '\0';
    }
    size_t start = rlen > 0 ? rlen : 1;
    for (size_t i = start; i < len; i++) {
        if (zonda_is_sep(copy[i])) {
            char saved = copy[i];
            copy[i] = '\0';
            if (zonda_mkdir_utf8(copy, 0777) != 0 && errno != EEXIST) {
                if (out_errno) *out_errno = errno;
                free(copy);
                return -1;
            }
            copy[i] = saved;
        }
    }
    if (zonda_mkdir_utf8(copy, 0777) != 0 && errno != EEXIST) {
        if (out_errno) *out_errno = errno;
        free(copy);
        return -1;
    }
    zonda_file_id st;
    if (zonda_stat_utf8(copy, &st) != 0 || !st.is_dir) {
        if (out_errno) *out_errno = (errno != 0) ? errno : ENOTDIR;
        free(copy);
        return -1;
    }
    free(copy);
    return 0;
}

static uint32_t rand_u32(void) {
    uint32_t v = 0;
    if (zonda_random_bytes(&v, sizeof(v)) != 0) {
        v = zonda_getpid() ^ 0x9e3779b9U;
    }
    return v;
}

// ============================================================================
// Self-contained FIPS 180-4 SHA-256
// ============================================================================

typedef struct {
    uint32_t state[8];
    uint64_t bitlen;
    uint8_t buf[64];
    size_t buflen;
} Sha256Ctx;

static const uint32_t SHA256_K[64] = {
    0x428a2f98U, 0x71374491U, 0xb5c0fbcfU, 0xe9b5dba5U,
    0x3956c25bU, 0x59f111f1U, 0x923f82a4U, 0xab1c5ed5U,
    0xd807aa98U, 0x12835b01U, 0x243185beU, 0x550c7dc3U,
    0x72be5d74U, 0x80deb1feU, 0x9bdc06a7U, 0xc19bf174U,
    0xe49b69c1U, 0xefbe4786U, 0x0fc19dc6U, 0x240ca1ccU,
    0x2de92c6fU, 0x4a7484aaU, 0x5cb0a9dcU, 0x76f988daU,
    0x983e5152U, 0xa831c66dU, 0xb00327c8U, 0xbf597fc7U,
    0xc6e00bf3U, 0xd5a79147U, 0x06ca6351U, 0x14292967U,
    0x27b70a85U, 0x2e1b2138U, 0x4d2c6dfcU, 0x53380d13U,
    0x650a7354U, 0x766a0abbU, 0x81c2c92eU, 0x92722c85U,
    0xa2bfe8a1U, 0xa81a664bU, 0xc24b8b70U, 0xc76c51a3U,
    0xd192e819U, 0xd6990624U, 0xf40e3585U, 0x106aa070U,
    0x19a4c116U, 0x1e376c08U, 0x2748774cU, 0x34b0bcb5U,
    0x391c0cb3U, 0x4ed8aa4aU, 0x5b9cca4fU, 0x682e6ff3U,
    0x748f82eeU, 0x78a5636fU, 0x84c87814U, 0x8cc70208U,
    0x90befffaU, 0xa4506cebU, 0xbef9a3f7U, 0xc67178f2U,
};

static inline uint32_t rotr32(uint32_t x, uint32_t n) {
    return (x >> n) | (x << (32U - n));
}

static void sha256_init(Sha256Ctx *ctx) {
    ctx->state[0] = 0x6a09e667U;
    ctx->state[1] = 0xbb67ae85U;
    ctx->state[2] = 0x3c6ef372U;
    ctx->state[3] = 0xa54ff53aU;
    ctx->state[4] = 0x510e527fU;
    ctx->state[5] = 0x9b05688cU;
    ctx->state[6] = 0x1f83d9abU;
    ctx->state[7] = 0x5be0cd19U;
    ctx->bitlen = 0;
    ctx->buflen = 0;
}

static void sha256_transform(Sha256Ctx *ctx, const uint8_t block[64]) {
    uint32_t w[64];
    for (int i = 0; i < 16; i++) {
        w[i] = ((uint32_t)block[i * 4] << 24)
             | ((uint32_t)block[i * 4 + 1] << 16)
             | ((uint32_t)block[i * 4 + 2] << 8)
             | ((uint32_t)block[i * 4 + 3]);
    }
    for (int i = 16; i < 64; i++) {
        uint32_t s0 = rotr32(w[i - 15], 7) ^ rotr32(w[i - 15], 18) ^ (w[i - 15] >> 3);
        uint32_t s1 = rotr32(w[i - 2], 17) ^ rotr32(w[i - 2], 19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16] + s0 + w[i - 7] + s1;
    }

    uint32_t a = ctx->state[0];
    uint32_t b = ctx->state[1];
    uint32_t c = ctx->state[2];
    uint32_t d = ctx->state[3];
    uint32_t e = ctx->state[4];
    uint32_t f = ctx->state[5];
    uint32_t g = ctx->state[6];
    uint32_t h = ctx->state[7];

    for (int i = 0; i < 64; i++) {
        uint32_t S1 = rotr32(e, 6) ^ rotr32(e, 11) ^ rotr32(e, 25);
        uint32_t ch = (e & f) ^ ((~e) & g);
        uint32_t temp1 = h + S1 + ch + SHA256_K[i] + w[i];
        uint32_t S0 = rotr32(a, 2) ^ rotr32(a, 13) ^ rotr32(a, 22);
        uint32_t maj = (a & b) ^ (a & c) ^ (b & c);
        uint32_t temp2 = S0 + maj;

        h = g;
        g = f;
        f = e;
        e = d + temp1;
        d = c;
        c = b;
        b = a;
        a = temp1 + temp2;
    }

    ctx->state[0] += a;
    ctx->state[1] += b;
    ctx->state[2] += c;
    ctx->state[3] += d;
    ctx->state[4] += e;
    ctx->state[5] += f;
    ctx->state[6] += g;
    ctx->state[7] += h;
}

static void sha256_update(Sha256Ctx *ctx, const uint8_t *data, size_t len) {
    size_t i = 0;
    if (ctx->buflen > 0) {
        while (i < len && ctx->buflen < 64) {
            ctx->buf[ctx->buflen++] = data[i++];
        }
        if (ctx->buflen == 64) {
            sha256_transform(ctx, ctx->buf);
            ctx->bitlen += 512;
            ctx->buflen = 0;
        }
    }
    while (i + 64 <= len) {
        sha256_transform(ctx, data + i);
        ctx->bitlen += 512;
        i += 64;
    }
    while (i < len) {
        ctx->buf[ctx->buflen++] = data[i++];
    }
}

static void sha256_final_hex(Sha256Ctx *ctx, char out_hex[65]) {
    uint64_t total_bits = ctx->bitlen + (uint64_t)ctx->buflen * 8ULL;
    ctx->buf[ctx->buflen++] = 0x80;
    if (ctx->buflen > 56) {
        while (ctx->buflen < 64) ctx->buf[ctx->buflen++] = 0;
        sha256_transform(ctx, ctx->buf);
        ctx->buflen = 0;
    }
    while (ctx->buflen < 56) ctx->buf[ctx->buflen++] = 0;
    for (int i = 0; i < 8; i++) {
        ctx->buf[56 + i] = (uint8_t)(total_bits >> (56 - i * 8));
    }
    sha256_transform(ctx, ctx->buf);

    static const char HEX[] = "0123456789abcdef";
    for (int i = 0; i < 8; i++) {
        uint32_t v = ctx->state[i];
        for (int b = 0; b < 4; b++) {
            uint8_t byte = (uint8_t)(v >> (24 - b * 8));
            out_hex[i * 8 + b * 2] = HEX[byte >> 4];
            out_hex[i * 8 + b * 2 + 1] = HEX[byte & 0x0f];
        }
    }
    out_hex[64] = '\0';
}

// ============================================================================
// Safe POSIX file opening & I/O helpers
// ============================================================================

// Opens a regular file read-only without following symlinks or blocking on FIFOs.
// Returns M2_OK with *out_fd >= 0 and *out_st populated, or M2_ERR_PATH_TRAVERSAL on symlink,
// M2_ERR_OPEN_FAILED on non-regular file (FIFO/dir/device), or M2_ERR_IO on stat/open error.
static int open_regular_ro(
    const char *path,
    zonda_fd_t *out_fd,
    zonda_file_id *out_st,
    char *err_buf,
    size_t err_cap,
    int32_t *out_errno
) {
    *out_fd = ZONDA_INVALID_FD;
    zonda_file_id lst;
    if (zonda_lstat_utf8(path, &lst) != 0) {
        int e = errno;
        if (out_errno) *out_errno = e;
        set_err(err_buf, err_cap, path);
        return M2_ERR_IO;
    }
    if (lst.is_symlink) {
        set_err(err_buf, err_cap, path);
        return M2_ERR_PATH_TRAVERSAL;
    }
    if (!lst.is_reg) {
        set_err(err_buf, err_cap, "media source must be a regular file");
        return M2_ERR_OPEN_FAILED;
    }

    zonda_file_id fst;
    zonda_fd_t fd = zonda_open_ro_nofollow(path, &fst);
    if (!zonda_fd_valid(fd)) {
        int e = errno;
        if (e == ELOOP) {
            set_err(err_buf, err_cap, path);
            return M2_ERR_PATH_TRAVERSAL;
        }
        if (out_errno) *out_errno = e;
        set_err(err_buf, err_cap, path);
        return M2_ERR_IO;
    }
    if (!fst.is_reg) {
        zonda_close_fd(fd);
        set_err(err_buf, err_cap, "media source must be a regular file");
        return M2_ERR_OPEN_FAILED;
    }
    *out_fd = fd;
    if (out_st) *out_st = fst;
    return M2_OK;
}

static int sha256_regular_path(
    const char *path,
    char out_hex[65],
    char *err_buf,
    size_t err_cap,
    int32_t *out_errno
) {
    zonda_fd_t fd = ZONDA_INVALID_FD;
    zonda_file_id st;
    int rc = open_regular_ro(path, &fd, &st, err_buf, err_cap, out_errno);
    if (rc != M2_OK) return rc;

    Sha256Ctx ctx;
    sha256_init(&ctx);
    uint8_t buf[65536];
    for (;;) {
        int64_t n = zonda_read_fd(fd, buf, sizeof(buf));
        if (n < 0) {
            if (errno == EINTR) continue;
            int e = errno;
            zonda_close_fd(fd);
            if (out_errno) *out_errno = e;
            set_err(err_buf, err_cap, path);
            return M2_ERR_IO;
        }
        if (n == 0) break;
        sha256_update(&ctx, buf, (size_t)n);
    }
    zonda_close_fd(fd);
    sha256_final_hex(&ctx, out_hex);
    return M2_OK;
}

// The checksum of a file in `assets/`.
static int sha256_asset(const char *path, char out_hex[65], char *err_buf, size_t err_cap, int32_t *out_errno) {
    int rc = sha256_regular_path(path, out_hex, err_buf, err_cap, out_errno);
    return rc == M2_ERR_IO ? M2_ERR_HASH_IO : rc;
}

static int write_all_fd(zonda_fd_t fd, const uint8_t *data, size_t len, int32_t *out_errno) {
    size_t off = 0;
    int32_t fault = m2_test_fault_point(M2_OP_WRITE);
    bool hit = g_fault.at != 0 && g_fault.count == g_fault.at;
    if (fault != 0 || (hit && g_fault.mode == M2_FAULT_CORRUPT)) {
        // A stopped write leaves half of its bytes; a corrupted one changes the first byte.
        uint8_t wrong = (uint8_t)(len > 0 ? data[0] ^ 0xFFU : 0U);
        int64_t n = 0;
        if (fault != 0 && hit) n = zonda_write_fd(fd, data, len / 2);
        if (fault == 0 && len > 0) n = zonda_write_fd(fd, &wrong, 1);
        if (fault != 0 || n < 0) {
            if (out_errno) *out_errno = fault != 0 ? fault : errno;
            return -1;
        }
        off = (size_t)n;
    }
    while (off < len) {
        size_t chunk = len - off;
        if (g_test_fail_after_bytes >= 0) {
            int64_t remaining = g_test_fail_after_bytes - g_test_written_bytes;
            if (remaining <= 0) {
                if (out_errno) *out_errno = ENOSPC;
                return -1;
            }
            if ((uint64_t)chunk > (uint64_t)remaining) {
                chunk = (size_t)remaining;
            }
        }
        int64_t n = zonda_write_fd(fd, data + off, chunk);
        if (n < 0) {
            if (errno == EINTR) continue;
            if (out_errno) *out_errno = errno;
            return -1;
        }
        off += (size_t)n;
        if (g_test_fail_after_bytes >= 0) {
            g_test_written_bytes += n;
        }
    }
    return 0;
}

// ============================================================================
// Exported hashing & file inspection helpers
// ============================================================================

void m2_sha256_bytes(const uint8_t *data, size_t len, uint8_t *out_hex, size_t out_cap) {
    if (!out_hex || out_cap < 64) return;
    Sha256Ctx ctx;
    sha256_init(&ctx);
    if (len > 0 && data) sha256_update(&ctx, data, len);
    char hex[65];
    sha256_final_hex(&ctx, hex);
    memcpy(out_hex, hex, 64);
}

int32_t m2_sha256_file(
    const uint8_t *path_ptr,
    size_t path_len,
    uint8_t *out_hex,
    size_t out_cap,
    uint8_t *err_buf,
    size_t err_cap,
    int32_t *out_errno
) {
    if (out_errno) *out_errno = 0;
    if (has_forbidden_path_bytes_or_parent(path_ptr, path_len)) {
        set_err((char *)err_buf, err_cap, "path traversal rejected");
        return M2_ERR_PATH_TRAVERSAL;
    }
    if (!out_hex || out_cap < 64) {
        set_err((char *)err_buf, err_cap, "output buffer too small");
        return M2_ERR_INVALID_FIELD;
    }
    char *path = dup_slice(path_ptr, path_len);
    if (!path) {
        set_err((char *)err_buf, err_cap, "out of memory");
        return M2_ERR_IO;
    }
    char hex[65];
    int rc = sha256_regular_path(path, hex, (char *)err_buf, err_cap, out_errno);
    free(path);
    if (rc != M2_OK) return rc;
    memcpy(out_hex, hex, 64);
    return M2_OK;
}

// Opens source read-only (O_NOFOLLOW | O_NONBLOCK), verifies regular file, reads up to 16 magic
// bytes, returns size_bytes and canonical path.
int32_t m2_inspect_source(
    const uint8_t *path_ptr,
    size_t path_len,
    uint8_t *magic_buf,
    size_t magic_cap,
    uint64_t *out_magic_len,
    uint64_t *out_size_bytes,
    uint8_t *canon_buf,
    size_t canon_cap,
    uint64_t *out_canon_len,
    uint8_t *err_buf,
    size_t err_cap,
    int32_t *out_errno
) {
    if (out_errno) *out_errno = 0;
    if (out_magic_len) *out_magic_len = 0;
    if (out_size_bytes) *out_size_bytes = 0;
    if (out_canon_len) *out_canon_len = 0;

    if (has_forbidden_path_bytes_or_parent(path_ptr, path_len)) {
        set_err((char *)err_buf, err_cap, "path traversal rejected");
        return M2_ERR_PATH_TRAVERSAL;
    }
    char *path = dup_slice(path_ptr, path_len);
    if (!path) {
        set_err((char *)err_buf, err_cap, "out of memory");
        return M2_ERR_IO;
    }
    zonda_fd_t fd = ZONDA_INVALID_FD;
    zonda_file_id st;
    int rc = open_regular_ro(path, &fd, &st, (char *)err_buf, err_cap, out_errno);
    if (rc != M2_OK) {
        free(path);
        return rc;
    }
    if (out_size_bytes) *out_size_bytes = (st.size > 0) ? (uint64_t)st.size : 0ULL;

    if (magic_buf && magic_cap > 0) {
        size_t want = magic_cap < 16 ? magic_cap : 16;
        size_t got = 0;
        while (got < want) {
            int64_t n = zonda_read_fd(fd, magic_buf + got, want - got);
            if (n < 0) {
                if (errno == EINTR) continue;
                int e = errno;
                zonda_close_fd(fd);
                if (out_errno) *out_errno = e;
                set_err((char *)err_buf, err_cap, path);
                free(path);
                return M2_ERR_IO;
            }
            if (n == 0) break;
            got += (size_t)n;
        }
        if (out_magic_len) *out_magic_len = (uint64_t)got;
    }
    zonda_close_fd(fd);

    if (canon_buf && canon_cap > 0) {
        char *canon = zonda_realpath_utf8(path);
        if (!canon) {
            int e = errno;
            if (out_errno) *out_errno = e;
            set_err((char *)err_buf, err_cap, path);
            free(path);
            return M2_ERR_IO;
        }
        size_t clen = strlen(canon);
        if (clen > canon_cap) {
            free(canon);
            free(path);
            set_err((char *)err_buf, err_cap, "canonical path exceeds buffer");
            return M2_ERR_IO;
        }
        memcpy(canon_buf, canon, clen);
        if (out_canon_len) *out_canon_len = (uint64_t)clen;
        free(canon);
    }

    free(path);
    return M2_OK;
}

// Reads a bounded regular file (rejecting symlinks, FIFOs, dirs, and files > max_bytes).
int32_t m2_read_regular_bounded(
    const uint8_t *path_ptr,
    size_t path_len,
    uint64_t max_bytes,
    uint8_t *out_buf,
    size_t out_cap,
    uint64_t *out_len,
    uint8_t *err_buf,
    size_t err_cap,
    int32_t *out_errno
) {
    if (out_errno) *out_errno = 0;
    if (out_len) *out_len = 0;
    if (has_forbidden_path_bytes_or_parent(path_ptr, path_len)) {
        set_err((char *)err_buf, err_cap, "path traversal rejected");
        return M2_ERR_PATH_TRAVERSAL;
    }
    char *path = dup_slice(path_ptr, path_len);
    if (!path) {
        set_err((char *)err_buf, err_cap, "out of memory");
        return M2_ERR_IO;
    }
    zonda_fd_t fd = ZONDA_INVALID_FD;
    zonda_file_id st;
    int rc = open_regular_ro(path, &fd, &st, (char *)err_buf, err_cap, out_errno);
    if (rc != M2_OK) {
        free(path);
        return rc;
    }
    uint64_t sz = (st.size > 0) ? (uint64_t)st.size : 0ULL;
    if (sz > max_bytes || sz > (uint64_t)out_cap) {
        zonda_close_fd(fd);
        free(path);
        if (out_len) *out_len = sz;
        set_err((char *)err_buf, err_cap, "file exceeds maximum allowed size");
        return M2_ERR_AUDIO_LIMIT_EXCEEDED;
    }
    size_t total = 0;
    for (;;) {
        if (total >= out_cap) {
            uint8_t extra = 0;
            int64_t probe = zonda_read_fd(fd, &extra, 1);
            if (probe > 0) {
                zonda_close_fd(fd);
                free(path);
                if (out_len) *out_len = (uint64_t)total + 1ULL;
                set_err((char *)err_buf, err_cap, "file grew past maximum allowed size");
                return M2_ERR_AUDIO_LIMIT_EXCEEDED;
            }
            break;
        }
        int64_t n = zonda_read_fd(fd, out_buf + total, out_cap - total);
        if (n < 0) {
            if (errno == EINTR) continue;
            int e = errno;
            zonda_close_fd(fd);
            if (out_errno) *out_errno = e;
            set_err((char *)err_buf, err_cap, path);
            free(path);
            return M2_ERR_IO;
        }
        if (n == 0) break;
        total += (size_t)n;
        if ((uint64_t)total > max_bytes) {
            zonda_close_fd(fd);
            free(path);
            if (out_len) *out_len = (uint64_t)total;
            set_err((char *)err_buf, err_cap, "file exceeds maximum allowed size");
            return M2_ERR_AUDIO_LIMIT_EXCEEDED;
        }
    }
    zonda_close_fd(fd);
    free(path);
    if (out_len) *out_len = (uint64_t)total;
    return M2_OK;
}

int32_t m2_is_same_filesystem(
    const uint8_t *a_ptr, size_t a_len,
    const uint8_t *b_ptr, size_t b_len
) {
    char *a = dup_slice(a_ptr, a_len);
    char *b = dup_slice(b_ptr, b_len);
    if (!a || !b) {
        free(a);
        free(b);
        return 0;
    }
    zonda_file_id sa, sb;
    int same = (zonda_stat_utf8(a, &sa) == 0 && zonda_stat_utf8(b, &sb) == 0 && sa.dev == sb.dev) ? 1 : 0;
    free(a);
    free(b);
    return same;
}

int32_t m2_canonicalize_dir(
    const uint8_t *path_ptr,
    size_t path_len,
    uint8_t *canon_buf,
    size_t canon_cap,
    uint64_t *out_canon_len,
    uint8_t *err_buf,
    size_t err_cap,
    int32_t *out_errno
) {
    if (out_errno) *out_errno = 0;
    if (out_canon_len) *out_canon_len = 0;
    if (has_forbidden_path_bytes_or_parent(path_ptr, path_len)) {
        set_err((char *)err_buf, err_cap, "path traversal rejected");
        return M2_ERR_PATH_TRAVERSAL;
    }
    char *path = dup_slice(path_ptr, path_len);
    if (!path) {
        set_err((char *)err_buf, err_cap, "out of memory");
        return M2_ERR_IO;
    }
    char *canon = zonda_realpath_utf8(path);
    if (!canon) {
        int e = errno;
        if (out_errno) *out_errno = e;
        set_err((char *)err_buf, err_cap, path);
        free(path);
        return M2_ERR_IO;
    }
    zonda_file_id st;
    if (zonda_stat_utf8(canon, &st) != 0) {
        int e = errno;
        if (out_errno) *out_errno = e;
        set_err((char *)err_buf, err_cap, canon);
        free(canon);
        free(path);
        return M2_ERR_IO;
    }
    if (!st.is_dir) {
        set_err((char *)err_buf, err_cap, canon);
        free(canon);
        free(path);
        return M2_ERR_NOT_A_DIRECTORY;
    }
    size_t clen = strlen(canon);
    if (!canon_buf || clen > canon_cap) {
        set_err((char *)err_buf, err_cap, "canonical path exceeds buffer");
        free(canon);
        free(path);
        return M2_ERR_IO;
    }
    memcpy(canon_buf, canon, clen);
    if (out_canon_len) *out_canon_len = (uint64_t)clen;
    free(canon);
    free(path);
    return M2_OK;
}

// What stands at a path that need not be UTF-8. out_info[0] = kind (0 other, 1 file, 2 directory,
// 3 symlink), [1] = size, [2] = errno of a failed canonicalization, or 0. A symlink isn't
// canonicalized. Returns M2_ERR_IO with *out_errno when the entry itself can't be read.
int32_t m2_inspect_entry(
    const uint8_t *path_ptr, size_t path_len,
    int64_t *out_info, size_t info_len,
    uint8_t *canon_buf, size_t canon_cap,
    uint64_t *out_canon_len,
    int32_t *out_errno
) {
    *out_errno = 0;
    *out_canon_len = 0;
    if (info_len < 3 || (path_len > 0 && memchr(path_ptr, 0, path_len))) {
        *out_errno = EINVAL;
        return M2_ERR_IO;
    }
    char *path = dup_slice(path_ptr, path_len);
    if (!path) {
        *out_errno = ENOMEM;
        return M2_ERR_IO;
    }
    zonda_file_id st;
    if (zonda_lstat_utf8(path, &st) != 0) {
        *out_errno = errno;
        free(path);
        return M2_ERR_IO;
    }
    out_info[0] = st.is_reg ? 1 : st.is_dir ? 2 : st.is_symlink ? 3 : 0;
    out_info[1] = st.size;
    out_info[2] = 0;
    if (!st.is_symlink) {
        char *canon = zonda_realpath_utf8(path);
        size_t len = canon ? strlen(canon) : 0;
        if (!canon) {
            out_info[2] = errno;
        } else if (len > canon_cap) {
            out_info[2] = ENAMETOOLONG;
        } else {
            memcpy(canon_buf, canon, len);
            *out_canon_len = (uint64_t)len;
        }
        free(canon);
    }
    free(path);
    return M2_OK;
}

static int compare_names(const void *a, const void *b) {
    return strcmp(*(char *const *)a, *(char *const *)b);
}

// Lists at most `max_names` names of a directory, in the order of the directory, and then sorts
// them. Each is written with a NUL behind it. *out_read_errno is set when reading stopped early.
int32_t m2_list_dir_bounded(
    const uint8_t *path_ptr, size_t path_len,
    uint64_t max_names,
    uint8_t *out_names, size_t names_cap,
    uint64_t *out_names_len,
    int32_t *out_read_errno,
    int32_t *out_errno
) {
    *out_errno = 0;
    *out_read_errno = 0;
    *out_names_len = 0;
    char *path = dup_slice(path_ptr, path_len);
    char **names = calloc(max_names > 0 ? max_names : 1, sizeof(*names));
    if (!path || !names) {
        free(path);
        free(names);
        *out_errno = ENOMEM;
        return M2_ERR_IO;
    }
    zonda_dir_t *dir = zonda_dir_open_utf8(path);
    if (!dir) {
        *out_errno = errno;
        free(path);
        free(names);
        return M2_ERR_IO;
    }
    size_t count = 0;
    size_t bytes = 0;
    while (count < max_names) {
        int read_err = 0;
        const char *d_name = zonda_dir_next_utf8(dir, &read_err);
        if (!d_name) {
            *out_read_errno = read_err;
            break;
        }
        if (strcmp(d_name, ".") == 0 || strcmp(d_name, "..") == 0) continue;
        size_t len = strlen(d_name) + 1;
        char *name = bytes + len <= names_cap ? zonda_strdup(d_name) : NULL;
        if (!name) {
            *out_read_errno = ENOMEM;
            break;
        }
        bytes += len;
        names[count++] = name;
    }
    zonda_dir_close(dir);
    qsort(names, count, sizeof(*names), compare_names);
    size_t at = 0;
    for (size_t i = 0; i < count; i++) {
        size_t len = strlen(names[i]) + 1;
        memcpy(out_names + at, names[i], len);
        at += len;
        free(names[i]);
    }
    *out_names_len = (uint64_t)at;
    free(names);
    free(path);
    return M2_OK;
}

// Test / diagnostic file-identity helpers: lstat info, symlink, chmod, set_len.
// out_info[0]=dev, [1]=ino, [2]=nlink, [3]=size, [4]=mtime_sec, [5]=mtime_nsec, [6]=is_symlink, [7]=is_file
int32_t m2_lstat_info(
    const uint8_t *path_ptr, size_t path_len,
    int64_t *out_info, size_t out_len
) {
    if (!out_info || out_len < 8) return -1;
    char *path = dup_slice(path_ptr, path_len);
    if (!path) return -1;
    zonda_file_id st;
    if (zonda_lstat_utf8(path, &st) != 0) {
        free(path);
        return -1;
    }
    free(path);
    out_info[0] = (int64_t)st.dev;
    out_info[1] = (int64_t)st.ino;
    out_info[2] = (int64_t)st.nlink;
    out_info[3] = st.size;
    out_info[4] = st.mtime_sec;
    out_info[5] = st.mtime_nsec;
    out_info[6] = st.is_symlink ? 1 : 0;
    out_info[7] = st.is_reg ? 1 : 0;
    return 0;
}

int32_t m2_symlink(
    const uint8_t *target_ptr, size_t target_len,
    const uint8_t *link_ptr, size_t link_len
) {
    char *target = dup_slice(target_ptr, target_len);
    char *linkp = dup_slice(link_ptr, link_len);
    if (!target || !linkp) {
        free(target);
        free(linkp);
        return -1;
    }
    int rc = zonda_symlink_utf8(target, linkp);
    free(target);
    free(linkp);
    return rc;
}

int32_t m2_chmod(const uint8_t *path_ptr, size_t path_len, uint32_t mode) {
    char *path = dup_slice(path_ptr, path_len);
    if (!path) return -1;
    int rc = zonda_chmod_utf8(path, mode);
    free(path);
    return rc;
}

int32_t m2_truncate(const uint8_t *path_ptr, size_t path_len, uint64_t new_len) {
    char *path = dup_slice(path_ptr, path_len);
    if (!path) return -1;
    int rc = zonda_truncate_utf8(path, new_len);
    free(path);
    return rc;
}

// ============================================================================
// FFmpeg video & audio probing
// ============================================================================

static bool is_attached_pic(const AVStream *s) {
    return s && ((s->disposition & AV_DISPOSITION_ATTACHED_PIC) != 0);
}

static bool is_full_range_pix_fmt(enum AVPixelFormat fmt) {
    return fmt == AV_PIX_FMT_YUVJ411P
        || fmt == AV_PIX_FMT_YUVJ420P
        || fmt == AV_PIX_FMT_YUVJ422P
        || fmt == AV_PIX_FMT_YUVJ440P
        || fmt == AV_PIX_FMT_YUVJ444P;
}

static int find_best_video_stream_no_cover(AVFormatContext *ictx) {
    int best = av_find_best_stream(ictx, AVMEDIA_TYPE_VIDEO, -1, -1, NULL, 0);
    if (best >= 0 && (unsigned)best < ictx->nb_streams && !is_attached_pic(ictx->streams[best])) {
        return best;
    }
    for (unsigned i = 0; i < ictx->nb_streams; i++) {
        AVStream *s = ictx->streams[i];
        if (s && s->codecpar && s->codecpar->codec_type == AVMEDIA_TYPE_VIDEO && !is_attached_pic(s)) {
            return (int)i;
        }
    }
    return -1;
}

int32_t m2_probe_video(
    const uint8_t *path_ptr,
    size_t path_len,
    int64_t *out_fields,
    size_t out_fields_len,
    uint8_t *matrix_buf,
    size_t matrix_cap,
    uint8_t *codec_buf,
    size_t codec_cap,
    uint64_t *out_codec_len,
    uint8_t *err_buf,
    size_t err_cap,
    int32_t *out_errno
) {
    if (out_errno) *out_errno = 0;
    if (out_codec_len) *out_codec_len = 0;
    if (!out_fields || out_fields_len < M2_VF_COUNT) {
        set_err((char *)err_buf, err_cap, "video probe output buffer too small");
        return M2_ERR_INVALID_FIELD;
    }
    memset(out_fields, 0, M2_VF_COUNT * sizeof(int64_t));

    if (has_forbidden_path_bytes_or_parent(path_ptr, path_len)) {
        set_err((char *)err_buf, err_cap, "path traversal rejected");
        return M2_ERR_PATH_TRAVERSAL;
    }
    ensure_ffmpeg_init();

    char *path = dup_slice(path_ptr, path_len);
    if (!path) {
        set_err((char *)err_buf, err_cap, "out of memory");
        return M2_ERR_IO;
    }

    // Check file exists, is regular, non-empty, and not a blocking FIFO.
    zonda_fd_t check_fd = ZONDA_INVALID_FD;
    zonda_file_id st;
    int open_rc = open_regular_ro(path, &check_fd, &st, (char *)err_buf, err_cap, out_errno);
    if (open_rc != M2_OK) {
        free(path);
        return open_rc;
    }
    zonda_close_fd(check_fd);
    if (st.size <= 0) {
        free(path);
        set_err((char *)err_buf, err_cap, "expected a non-empty regular video file");
        return M2_ERR_OPEN_FAILED;
    }

    AVFormatContext *ictx = NULL;
    int av_rc = media_open(&ictx, path, (char *)err_buf, err_cap);
    if (av_rc < 0) {
        free(path);
        return M2_ERR_OPEN_FAILED;
    }

    int64_t flags = 0;
    for (unsigned i = 0; i < ictx->nb_streams; i++) {
        if (is_attached_pic(ictx->streams[i])) {
            flags |= 1;
            break;
        }
    }

    int audio_idx = av_find_best_stream(ictx, AVMEDIA_TYPE_AUDIO, -1, -1, NULL, 0);
    if (audio_idx >= 0 && (unsigned)audio_idx < ictx->nb_streams) {
        AVStream *as = ictx->streams[audio_idx];
        if (as && as->codecpar) {
            flags |= 2;
            out_fields[M2_VF_AUDIO_CHANNELS] = as->codecpar->ch_layout.nb_channels;
            out_fields[M2_VF_AUDIO_SAMPLE_RATE] = as->codecpar->sample_rate;
        }
    }
    out_fields[M2_VF_FLAGS] = flags;

    int vidx = find_best_video_stream_no_cover(ictx);
    if (vidx < 0) {
        set_err((char *)err_buf, err_cap, path);
        avformat_close_input(&ictx);
        free(path);
        return M2_ERR_NO_VIDEO_STREAM;
    }

    AVStream *stream = ictx->streams[vidx];
    const AVCodec *codec = avcodec_find_decoder(stream->codecpar->codec_id);
    if (!codec) {
        set_err((char *)err_buf, err_cap, "decoder not found for video stream");
        avformat_close_input(&ictx);
        free(path);
        return M2_ERR_OPEN_FAILED;
    }
    AVCodecContext *dec = avcodec_alloc_context3(codec);
    if (!dec) {
        set_err((char *)err_buf, err_cap, "failed to allocate video decoder context");
        avformat_close_input(&ictx);
        free(path);
        return M2_ERR_OPEN_FAILED;
    }
    av_rc = avcodec_parameters_to_context(dec, stream->codecpar);
    if (av_rc < 0) {
        format_av_err(av_rc, (char *)err_buf, err_cap);
        avcodec_free_context(&dec);
        avformat_close_input(&ictx);
        free(path);
        return M2_ERR_OPEN_FAILED;
    }
    av_rc = avcodec_open2(dec, codec, NULL);
    if (av_rc < 0) {
        format_av_err(av_rc, (char *)err_buf, err_cap);
        avcodec_free_context(&dec);
        avformat_close_input(&ictx);
        free(path);
        return M2_ERR_OPEN_FAILED;
    }

    out_fields[M2_VF_CODED_WIDTH] = dec->width;
    out_fields[M2_VF_CODED_HEIGHT] = dec->height;

    AVRational sar = av_guess_sample_aspect_ratio(ictx, stream, NULL);
    out_fields[M2_VF_SAR_NUM] = sar.num;
    out_fields[M2_VF_SAR_DEN] = sar.den;

    const AVPacketSideData *sd = av_packet_side_data_get(
        stream->codecpar->coded_side_data,
        stream->codecpar->nb_coded_side_data,
        AV_PKT_DATA_DISPLAYMATRIX
    );
    if (sd && sd->data && sd->size >= 20 && matrix_buf && matrix_cap >= 36) {
        out_fields[M2_VF_HAS_MATRIX] = 1;
        size_t copy_len = sd->size < 36 ? sd->size : 36;
        memset(matrix_buf, 0, 36);
        memcpy(matrix_buf, sd->data, copy_len);
    }

    out_fields[M2_VF_AVG_FPS_NUM] = stream->avg_frame_rate.num;
    out_fields[M2_VF_AVG_FPS_DEN] = stream->avg_frame_rate.den;
    out_fields[M2_VF_R_FPS_NUM] = stream->r_frame_rate.num;
    out_fields[M2_VF_R_FPS_DEN] = stream->r_frame_rate.den;
    out_fields[M2_VF_TB_NUM] = stream->time_base.num;
    out_fields[M2_VF_TB_DEN] = stream->time_base.den;

    if (stream->start_time != AV_NOPTS_VALUE) {
        out_fields[M2_VF_HAS_START_TIME] = 1;
        out_fields[M2_VF_START_TIME] = stream->start_time;
    }
    if (ictx->start_time != AV_NOPTS_VALUE) {
        out_fields[M2_VF_HAS_CONTAINER_START] = 1;
        out_fields[M2_VF_CONTAINER_START] = ictx->start_time;
    }
    out_fields[M2_VF_STREAM_DURATION] = (stream->duration != AV_NOPTS_VALUE) ? stream->duration : 0;
    out_fields[M2_VF_CONTAINER_DURATION] = (ictx->duration != AV_NOPTS_VALUE) ? ictx->duration : 0;
    out_fields[M2_VF_STREAM_FRAMES] = stream->nb_frames;

    out_fields[M2_VF_IS_YUV420P] = (dec->pix_fmt == AV_PIX_FMT_YUV420P) ? 1 : 0;

    int64_t cspace = 0; // Bt709
    if (dec->colorspace == AVCOL_SPC_BT470BG || dec->colorspace == AVCOL_SPC_SMPTE170M) {
        cspace = 1; // Bt601
    }
    out_fields[M2_VF_COLOR_SPACE] = cspace;

    int64_t crange = 0; // Limited
    if (dec->color_range == AVCOL_RANGE_JPEG) {
        crange = 1; // Full
    } else if (dec->color_range == AVCOL_RANGE_MPEG) {
        crange = 0; // Limited
    } else if (is_full_range_pix_fmt(dec->pix_fmt)) {
        crange = 1;
    }
    out_fields[M2_VF_COLOR_RANGE] = crange;

    const char *cname = avcodec_get_name(dec->codec_id);
    if (cname && codec_buf && codec_cap > 0) {
        size_t clen = strlen(cname);
        if (clen > codec_cap) clen = codec_cap;
        memcpy(codec_buf, cname, clen);
        if (out_codec_len) *out_codec_len = (uint64_t)clen;
    }

    // Count packets only when stream->nb_frames <= 0 (matching decode.rs:94-98).
    if (stream->nb_frames <= 0) {
        AVPacket *pkt = av_packet_alloc();
        if (pkt) {
            uint64_t count = 0;
            uint64_t scanned = 0;
            while (av_read_frame(ictx, pkt) >= 0) {
                scanned++;
                if (scanned > M2_MAX_PROBE_PACKETS) {
                    av_packet_unref(pkt);
                    break;
                }
                if (pkt->stream_index == vidx) {
                    count++;
                }
                av_packet_unref(pkt);
            }
            av_packet_free(&pkt);
            out_fields[M2_VF_PACKET_COUNT] = (int64_t)count;
        }
    }

    avcodec_free_context(&dec);
    avformat_close_input(&ictx);
    free(path);
    return M2_OK;
}

int32_t m2_probe_audio(
    const uint8_t *path_ptr,
    size_t path_len,
    int64_t *out_fields,
    size_t out_fields_len,
    uint8_t *codec_buf,
    size_t codec_cap,
    uint64_t *out_codec_len,
    uint8_t *err_buf,
    size_t err_cap,
    int32_t *out_errno
) {
    if (out_errno) *out_errno = 0;
    if (out_codec_len) *out_codec_len = 0;
    if (!out_fields || out_fields_len < M2_AF_COUNT) {
        set_err((char *)err_buf, err_cap, "audio probe output buffer too small");
        return M2_ERR_INVALID_FIELD;
    }
    memset(out_fields, 0, M2_AF_COUNT * sizeof(int64_t));

    if (has_forbidden_path_bytes_or_parent(path_ptr, path_len)) {
        set_err((char *)err_buf, err_cap, "path traversal rejected");
        return M2_ERR_PATH_TRAVERSAL;
    }
    ensure_ffmpeg_init();

    char *path = dup_slice(path_ptr, path_len);
    if (!path) {
        set_err((char *)err_buf, err_cap, "out of memory");
        return M2_ERR_IO;
    }

    zonda_fd_t check_fd = ZONDA_INVALID_FD;
    zonda_file_id st;
    int open_rc = open_regular_ro(path, &check_fd, &st, (char *)err_buf, err_cap, out_errno);
    if (open_rc != M2_OK) {
        free(path);
        return open_rc;
    }
    zonda_close_fd(check_fd);
    if (st.size <= 0) {
        free(path);
        set_err((char *)err_buf, err_cap, "expected a non-empty regular audio media file");
        return M2_ERR_OPEN_FAILED;
    }

    AVFormatContext *ictx = NULL;
    int av_rc = media_open(&ictx, path, (char *)err_buf, err_cap);
    if (av_rc < 0) {
        free(path);
        return M2_ERR_OPEN_FAILED;
    }

    for (unsigned i = 0; i < ictx->nb_streams; i++) {
        if (is_attached_pic(ictx->streams[i])) {
            out_fields[M2_AF_HAS_COVER_ART] = 1;
            break;
        }
    }

    int aidx = av_find_best_stream(ictx, AVMEDIA_TYPE_AUDIO, -1, -1, NULL, 0);
    if (aidx < 0) {
        set_err((char *)err_buf, err_cap, path);
        avformat_close_input(&ictx);
        free(path);
        return M2_ERR_NO_AUDIO_STREAM;
    }

    AVStream *stream = ictx->streams[aidx];
    const AVCodec *codec = avcodec_find_decoder(stream->codecpar->codec_id);
    if (!codec) {
        set_err((char *)err_buf, err_cap, "decoder not found for audio stream");
        avformat_close_input(&ictx);
        free(path);
        return M2_ERR_OPEN_FAILED;
    }
    AVCodecContext *dec = avcodec_alloc_context3(codec);
    if (!dec) {
        set_err((char *)err_buf, err_cap, "failed to allocate audio decoder context");
        avformat_close_input(&ictx);
        free(path);
        return M2_ERR_OPEN_FAILED;
    }
    av_rc = avcodec_parameters_to_context(dec, stream->codecpar);
    if (av_rc < 0) {
        format_av_err(av_rc, (char *)err_buf, err_cap);
        avcodec_free_context(&dec);
        avformat_close_input(&ictx);
        free(path);
        return M2_ERR_OPEN_FAILED;
    }
    av_rc = avcodec_open2(dec, codec, NULL);
    if (av_rc < 0) {
        format_av_err(av_rc, (char *)err_buf, err_cap);
        avcodec_free_context(&dec);
        avformat_close_input(&ictx);
        free(path);
        return M2_ERR_OPEN_FAILED;
    }

    int sample_rate = dec->sample_rate;
    int channels = dec->ch_layout.nb_channels;
    if (sample_rate <= 0 || channels <= 0) {
        set_err((char *)err_buf, err_cap, "audio stream has zero sample rate or channel count");
        avcodec_free_context(&dec);
        avformat_close_input(&ictx);
        free(path);
        return M2_ERR_UNSUPPORTED_FORMAT;
    }

    out_fields[M2_AF_SAMPLE_RATE] = sample_rate;
    out_fields[M2_AF_CHANNELS] = channels;
    out_fields[M2_AF_BIT_RATE] = (dec->bit_rate > 0) ? dec->bit_rate : 0;
    out_fields[M2_AF_TB_NUM] = stream->time_base.num;
    out_fields[M2_AF_TB_DEN] = stream->time_base.den;
    out_fields[M2_AF_STREAM_DURATION] = (stream->duration > 0 && stream->duration != AV_NOPTS_VALUE) ? stream->duration : 0;
    out_fields[M2_AF_CONTAINER_DURATION] = (ictx->duration > 0 && ictx->duration != AV_NOPTS_VALUE) ? ictx->duration : 0;

    const char *cname = avcodec_get_name(dec->codec_id);
    if (cname && codec_buf && codec_cap > 0) {
        size_t clen = strlen(cname);
        if (clen > codec_cap) clen = codec_cap;
        memcpy(codec_buf, cname, clen);
        if (out_codec_len) *out_codec_len = (uint64_t)clen;
    }

    // Scan packet duration only when neither stream nor container reports duration.
    bool has_header_dur = (out_fields[M2_AF_STREAM_DURATION] > 0 && stream->time_base.num > 0 && stream->time_base.den > 0)
                       || (out_fields[M2_AF_CONTAINER_DURATION] > 0);
    if (!has_header_dur && stream->time_base.num > 0 && stream->time_base.den > 0) {
        AVPacket *pkt = av_packet_alloc();
        if (pkt) {
            int64_t total_dur = 0;
            bool has_pts = false;
            int64_t min_pts = 0;
            int64_t max_end = 0;
            uint64_t scanned = 0;
            while (av_read_frame(ictx, pkt) >= 0) {
                scanned++;
                if (scanned > M2_MAX_PROBE_PACKETS) {
                    av_packet_unref(pkt);
                    break;
                }
                if (pkt->stream_index == aidx) {
                    int64_t dur = (pkt->duration > 0) ? pkt->duration : 0;
                    total_dur = sat_add_i64(total_dur, dur);
                    if (pkt->pts != AV_NOPTS_VALUE) {
                        if (!has_pts || pkt->pts < min_pts) min_pts = pkt->pts;
                        int64_t end = sat_add_i64(pkt->pts, dur);
                        if (!has_pts || end > max_end) max_end = end;
                        has_pts = true;
                    }
                }
                av_packet_unref(pkt);
            }
            av_packet_free(&pkt);
            int64_t span = (has_pts && max_end > min_pts) ? sat_sub_i64(max_end, min_pts) : total_dur;
            out_fields[M2_AF_PACKET_SPAN] = (span > 0) ? span : 0;
        }
    }

    avcodec_free_context(&dec);
    avformat_close_input(&ictx);
    free(path);
    return M2_OK;
}

// ============================================================================
// Audio extraction to 16 kHz mono PCM16 WAV (for Whisper)
// ============================================================================

typedef struct {
    zonda_fd_t fd;
    uint8_t buf[65536];
    size_t len;
} BufferedFd;

static int bfd_flush(BufferedFd *b, int32_t *out_errno) {
    if (b->len == 0) return 0;
    if (write_all_fd(b->fd, b->buf, b->len, out_errno) != 0) return -1;
    b->len = 0;
    return 0;
}

static int bfd_write(BufferedFd *b, const uint8_t *data, size_t n, int32_t *out_errno) {
    if (n == 0) return 0;
    if (n >= sizeof(b->buf)) {
        if (bfd_flush(b, out_errno) != 0) return -1;
        return write_all_fd(b->fd, data, n, out_errno);
    }
    if (b->len + n > sizeof(b->buf)) {
        if (bfd_flush(b, out_errno) != 0) return -1;
    }
    memcpy(b->buf + b->len, data, n);
    b->len += n;
    return 0;
}

static void put_u16_le(uint8_t *p, uint16_t v) {
    p[0] = (uint8_t)(v & 0xffU);
    p[1] = (uint8_t)((v >> 8) & 0xffU);
}

static void put_u32_le(uint8_t *p, uint32_t v) {
    p[0] = (uint8_t)(v & 0xffU);
    p[1] = (uint8_t)((v >> 8) & 0xffU);
    p[2] = (uint8_t)((v >> 16) & 0xffU);
    p[3] = (uint8_t)((v >> 24) & 0xffU);
}

static void build_wav_header(
    uint8_t hdr[44],
    uint32_t sample_rate,
    uint16_t channels,
    uint16_t bits_per_sample,
    uint32_t data_size
) {
    uint16_t block_align = (uint16_t)(channels * (bits_per_sample / 8));
    uint32_t byte_rate = sample_rate * (uint32_t)block_align;
    uint32_t riff_chunk_size = (data_size <= UINT32_MAX - 36U) ? (36U + data_size) : UINT32_MAX;

    memcpy(hdr + 0, "RIFF", 4);
    put_u32_le(hdr + 4, riff_chunk_size);
    memcpy(hdr + 8, "WAVE", 4);
    memcpy(hdr + 12, "fmt ", 4);
    put_u32_le(hdr + 16, 16U);
    put_u16_le(hdr + 20, 1U); // PCM
    put_u16_le(hdr + 22, channels);
    put_u32_le(hdr + 24, sample_rate);
    put_u32_le(hdr + 28, byte_rate);
    put_u16_le(hdr + 32, block_align);
    put_u16_le(hdr + 34, bits_per_sample);
    memcpy(hdr + 36, "data", 4);
    put_u32_le(hdr + 40, data_size);
}

typedef struct {
    SwrContext *swr;
    enum AVSampleFormat in_fmt;
    AVChannelLayout in_layout;
    int in_rate;
    bool initialized;
} WhisperResampler;

static void whisper_resampler_free(WhisperResampler *r) {
    if (r->swr) {
        swr_free(&r->swr);
    }
    av_channel_layout_uninit(&r->in_layout);
    r->initialized = false;
}

static int write_resampled_frame(
    const AVFrame *resampled,
    BufferedFd *bfd,
    const char *temp_path,
    uint64_t *total_pcm_bytes,
    uint64_t max_pcm_bytes,
    uint64_t *out_actual_bytes,
    char *err_buf,
    size_t err_cap,
    int32_t *out_errno
) {
    if (resampled->nb_samples <= 0) return M2_OK;
    uint64_t byte_len = (uint64_t)resampled->nb_samples * 2ULL;
    if (*total_pcm_bytes > UINT64_MAX - byte_len) {
        if (out_actual_bytes) *out_actual_bytes = UINT64_MAX;
        set_err(err_buf, err_cap, "extracted audio byte count overflow");
        return M2_ERR_AUDIO_LIMIT_EXCEEDED;
    }
    uint64_t next_total = *total_pcm_bytes + byte_len;
    if (next_total > max_pcm_bytes) {
        if (out_actual_bytes) *out_actual_bytes = next_total;
        set_err(err_buf, err_cap, "extracted audio exceeds maximum byte limit");
        return M2_ERR_AUDIO_LIMIT_EXCEEDED;
    }
    if (!resampled->data[0]
        || resampled->linesize[0] < 0
        || (uint64_t)resampled->linesize[0] < byte_len)
    {
        set_err(err_buf, err_cap, "resampled audio plane missing or shorter than sample count");
        return M2_ERR_DECODE_FAILED;
    }
    if (bfd_write(bfd, resampled->data[0], (size_t)byte_len, out_errno) != 0) {
        set_err(err_buf, err_cap, temp_path);
        return M2_ERR_IO;
    }
    *total_pcm_bytes = next_total;
    return M2_OK;
}

static int drain_audio_frames(
    AVCodecContext *dec,
    AVFrame *decoded,
    WhisperResampler *res,
    BufferedFd *bfd,
    const char *temp_path,
    uint64_t *total_pcm_bytes,
    uint64_t max_pcm_bytes,
    uint64_t *out_actual_bytes,
    char *err_buf,
    size_t err_cap,
    int32_t *out_errno
) {
    for (;;) {
        int r = avcodec_receive_frame(dec, decoded);
        if (r == AVERROR(EAGAIN) || r == AVERROR_EOF) {
            return M2_OK;
        }
        if (r < 0) {
            format_av_err(r, err_buf, err_cap);
            return M2_ERR_DECODE_FAILED;
        }

        if (decoded->sample_rate <= 0) {
            av_frame_unref(decoded);
            set_err(err_buf, err_cap, "decoded audio frame reported zero sample rate");
            return M2_ERR_DECODE_FAILED;
        }

        if (decoded->ch_layout.nb_channels <= 0 || decoded->ch_layout.order == AV_CHANNEL_ORDER_UNSPEC) {
            int ch = decoded->ch_layout.nb_channels > 0 ? decoded->ch_layout.nb_channels : 1;
            av_channel_layout_uninit(&decoded->ch_layout);
            av_channel_layout_default(&decoded->ch_layout, ch);
        }

        bool needs_new = !res->initialized
            || res->in_fmt != (enum AVSampleFormat)decoded->format
            || res->in_rate != decoded->sample_rate
            || av_channel_layout_compare(&res->in_layout, &decoded->ch_layout) != 0;

        if (needs_new) {
            whisper_resampler_free(res);
            AVChannelLayout out_layout = AV_CHANNEL_LAYOUT_MONO;
            int sret = swr_alloc_set_opts2(
                &res->swr,
                &out_layout,
                AV_SAMPLE_FMT_S16,
                (int)M2_WHISPER_SAMPLE_RATE,
                &decoded->ch_layout,
                (enum AVSampleFormat)decoded->format,
                decoded->sample_rate,
                0,
                NULL
            );
            if (sret < 0 || !res->swr) {
                av_frame_unref(decoded);
                format_av_err(sret, err_buf, err_cap);
                return M2_ERR_DECODE_FAILED;
            }
            sret = swr_init(res->swr);
            if (sret < 0) {
                av_frame_unref(decoded);
                format_av_err(sret, err_buf, err_cap);
                return M2_ERR_DECODE_FAILED;
            }
            res->in_fmt = (enum AVSampleFormat)decoded->format;
            res->in_rate = decoded->sample_rate;
            if (av_channel_layout_copy(&res->in_layout, &decoded->ch_layout) < 0) {
                av_frame_unref(decoded);
                set_err(err_buf, err_cap, "failed to copy audio channel layout");
                return M2_ERR_DECODE_FAILED;
            }
            res->initialized = true;
        }

        AVFrame *resampled = av_frame_alloc();
        if (!resampled) {
            av_frame_unref(decoded);
            set_err(err_buf, err_cap, "failed to allocate resampled audio frame");
            return M2_ERR_DECODE_FAILED;
        }
        resampled->format = AV_SAMPLE_FMT_S16;
        resampled->ch_layout = (AVChannelLayout)AV_CHANNEL_LAYOUT_MONO;
        resampled->sample_rate = (int)M2_WHISPER_SAMPLE_RATE;

        int cret = swr_convert_frame(res->swr, resampled, decoded);
        av_frame_unref(decoded);
        if (cret < 0) {
            av_frame_free(&resampled);
            format_av_err(cret, err_buf, err_cap);
            return M2_ERR_DECODE_FAILED;
        }
        int wrc = write_resampled_frame(
            resampled, bfd, temp_path, total_pcm_bytes, max_pcm_bytes,
            out_actual_bytes, err_buf, err_cap, out_errno
        );
        av_frame_free(&resampled);
        if (wrc != M2_OK) return wrc;
    }
}

int32_t m2_extract_audio_wav(
    const uint8_t *src_ptr,
    size_t src_len,
    const uint8_t *dst_ptr,
    size_t dst_len,
    uint64_t max_pcm_bytes,
    uint64_t *out_sample_count,
    uint64_t *out_actual_bytes,
    uint8_t *err_buf,
    size_t err_cap,
    int32_t *out_errno
) {
    if (out_errno) *out_errno = 0;
    if (out_sample_count) *out_sample_count = 0;
    if (out_actual_bytes) *out_actual_bytes = 0;

    if (has_forbidden_path_bytes_or_parent(src_ptr, src_len)) {
        set_err((char *)err_buf, err_cap, "source path traversal rejected");
        return M2_ERR_PATH_TRAVERSAL;
    }
    if (has_forbidden_path_bytes_or_parent(dst_ptr, dst_len)) {
        set_err((char *)err_buf, err_cap, "output path traversal rejected");
        return M2_ERR_PATH_TRAVERSAL;
    }
    ensure_ffmpeg_init();

    char *src_path = dup_slice(src_ptr, src_len);
    char *dst_path = dup_slice(dst_ptr, dst_len);
    if (!src_path || !dst_path) {
        free(src_path);
        free(dst_path);
        set_err((char *)err_buf, err_cap, "out of memory");
        return M2_ERR_IO;
    }

    zonda_fd_t check_fd = ZONDA_INVALID_FD;
    zonda_file_id st;
    int rc = open_regular_ro(src_path, &check_fd, &st, (char *)err_buf, err_cap, out_errno);
    if (rc != M2_OK) {
        free(src_path);
        free(dst_path);
        return rc;
    }
    zonda_close_fd(check_fd);
    if (st.size <= 0) {
        free(src_path);
        free(dst_path);
        set_err((char *)err_buf, err_cap, "expected a non-empty regular media file");
        return M2_ERR_OPEN_FAILED;
    }

    char *parent_dir = path_parent(dst_path);
    if (!parent_dir) {
        free(src_path);
        free(dst_path);
        set_err((char *)err_buf, err_cap, "out of memory");
        return M2_ERR_IO;
    }
    if (mkdir_p(parent_dir, out_errno) != 0) {
        set_err((char *)err_buf, err_cap, parent_dir);
        free(parent_dir);
        free(src_path);
        free(dst_path);
        return M2_ERR_IO;
    }

    AVFormatContext *ictx = NULL;
    int av_rc = media_open(&ictx, src_path, (char *)err_buf, err_cap);
    if (av_rc < 0) {
        free(parent_dir);
        free(src_path);
        free(dst_path);
        return M2_ERR_OPEN_FAILED;
    }

    int aidx = av_find_best_stream(ictx, AVMEDIA_TYPE_AUDIO, -1, -1, NULL, 0);
    if (aidx < 0) {
        set_err((char *)err_buf, err_cap, src_path);
        avformat_close_input(&ictx);
        free(parent_dir);
        free(src_path);
        free(dst_path);
        return M2_ERR_NO_AUDIO_STREAM;
    }

    AVStream *stream = ictx->streams[aidx];
    const AVCodec *codec = avcodec_find_decoder(stream->codecpar->codec_id);
    if (!codec) {
        set_err((char *)err_buf, err_cap, "audio decoder not found");
        avformat_close_input(&ictx);
        free(parent_dir);
        free(src_path);
        free(dst_path);
        return M2_ERR_OPEN_FAILED;
    }
    AVCodecContext *dec = avcodec_alloc_context3(codec);
    if (!dec) {
        set_err((char *)err_buf, err_cap, "failed to allocate audio decoder context");
        avformat_close_input(&ictx);
        free(parent_dir);
        free(src_path);
        free(dst_path);
        return M2_ERR_OPEN_FAILED;
    }
    av_rc = avcodec_parameters_to_context(dec, stream->codecpar);
    if (av_rc < 0 || (av_rc = avcodec_open2(dec, codec, NULL)) < 0) {
        format_av_err(av_rc, (char *)err_buf, err_cap);
        avcodec_free_context(&dec);
        avformat_close_input(&ictx);
        free(parent_dir);
        free(src_path);
        free(dst_path);
        return M2_ERR_OPEN_FAILED;
    }

    uint64_t seq = atomic_fetch_add_explicit(&g_audio_temp_counter, 1, memory_order_relaxed);
    char tmp_name[128];
    snprintf(
        tmp_name,
        sizeof(tmp_name),
        ".zonda-audio-%u-%llu-%08x.wav.tmp",
        (unsigned)zonda_getpid(),
        (unsigned long long)seq,
        rand_u32()
    );
    char *temp_path = path_join2(parent_dir, tmp_name);
    free(parent_dir);
    if (!temp_path) {
        avcodec_free_context(&dec);
        avformat_close_input(&ictx);
        free(src_path);
        free(dst_path);
        set_err((char *)err_buf, err_cap, "out of memory");
        return M2_ERR_IO;
    }

    zonda_fd_t tmp_fd = zonda_create_excl_nofollow(temp_path, true, 0600);
    if (!zonda_fd_valid(tmp_fd)) {
        int e = errno;
        if (out_errno) *out_errno = e;
        set_err((char *)err_buf, err_cap, temp_path);
        free(temp_path);
        avcodec_free_context(&dec);
        avformat_close_input(&ictx);
        free(src_path);
        free(dst_path);
        return M2_ERR_IO;
    }

    BufferedFd bfd = { .fd = tmp_fd, .len = 0 };
    WhisperResampler res = { 0 };
    AVPacket *pkt = av_packet_alloc();
    AVFrame *decoded = av_frame_alloc();
    uint64_t total_pcm_bytes = 0;
    rc = M2_OK;

    if (!pkt || !decoded) {
        set_err((char *)err_buf, err_cap, "failed to allocate FFmpeg packet/frame");
        rc = M2_ERR_DECODE_FAILED;
        goto cleanup;
    }

    uint8_t zero_hdr[44];
    memset(zero_hdr, 0, sizeof(zero_hdr));
    if (bfd_write(&bfd, zero_hdr, M2_WAV_HEADER_BYTES, out_errno) != 0) {
        set_err((char *)err_buf, err_cap, temp_path);
        rc = M2_ERR_IO;
        goto cleanup;
    }

    while (av_read_frame(ictx, pkt) >= 0) {
        if (pkt->stream_index != aidx) {
            av_packet_unref(pkt);
            continue;
        }
        int sret = avcodec_send_packet(dec, pkt);
        av_packet_unref(pkt);
        if (sret < 0) {
            format_av_err(sret, (char *)err_buf, err_cap);
            rc = M2_ERR_DECODE_FAILED;
            goto cleanup;
        }
        rc = drain_audio_frames(
            dec, decoded, &res, &bfd, temp_path, &total_pcm_bytes, max_pcm_bytes,
            out_actual_bytes, (char *)err_buf, err_cap, out_errno
        );
        if (rc != M2_OK) goto cleanup;
    }

    (void)avcodec_send_packet(dec, NULL);
    rc = drain_audio_frames(
        dec, decoded, &res, &bfd, temp_path, &total_pcm_bytes, max_pcm_bytes,
        out_actual_bytes, (char *)err_buf, err_cap, out_errno
    );
    if (rc != M2_OK) goto cleanup;

    if (res.initialized && res.swr) {
        for (int iter = 0; iter < 64; iter++) {
            AVFrame *flushed = av_frame_alloc();
            if (!flushed) {
                set_err((char *)err_buf, err_cap, "failed to allocate flush frame");
                rc = M2_ERR_DECODE_FAILED;
                goto cleanup;
            }
            flushed->format = AV_SAMPLE_FMT_S16;
            flushed->ch_layout = (AVChannelLayout)AV_CHANNEL_LAYOUT_MONO;
            flushed->sample_rate = (int)M2_WHISPER_SAMPLE_RATE;

            int fret = swr_convert_frame(res.swr, flushed, NULL);
            if (fret < 0) {
                av_frame_free(&flushed);
                format_av_err(fret, (char *)err_buf, err_cap);
                rc = M2_ERR_DECODE_FAILED;
                goto cleanup;
            }
            int produced = flushed->nb_samples;
            if (produced > 0) {
                rc = write_resampled_frame(
                    flushed, &bfd, temp_path, &total_pcm_bytes, max_pcm_bytes,
                    out_actual_bytes, (char *)err_buf, err_cap, out_errno
                );
            }
            av_frame_free(&flushed);
            if (rc != M2_OK) goto cleanup;
            if (produced == 0) break;
            if (swr_get_delay(res.swr, res.in_rate) <= 0) break;
        }
    }

    if (total_pcm_bytes == 0) {
        set_err((char *)err_buf, err_cap, "audio stream produced zero decodable samples");
        rc = M2_ERR_DECODE_FAILED;
        goto cleanup;
    }
    if (total_pcm_bytes > (uint64_t)UINT32_MAX) {
        if (out_actual_bytes) *out_actual_bytes = total_pcm_bytes;
        set_err((char *)err_buf, err_cap, "extracted WAV exceeds 4 GiB RIFF limit");
        rc = M2_ERR_AUDIO_LIMIT_EXCEEDED;
        goto cleanup;
    }

    if (bfd_flush(&bfd, out_errno) != 0) {
        set_err((char *)err_buf, err_cap, temp_path);
        rc = M2_ERR_IO;
        goto cleanup;
    }
    if (zonda_lseek_set(tmp_fd, 0) != 0) {
        if (out_errno) *out_errno = errno;
        set_err((char *)err_buf, err_cap, temp_path);
        rc = M2_ERR_IO;
        goto cleanup;
    }
    uint8_t hdr[44];
    build_wav_header(hdr, M2_WHISPER_SAMPLE_RATE, M2_WHISPER_CHANNELS, 16, (uint32_t)total_pcm_bytes);
    if (write_all_fd(tmp_fd, hdr, sizeof(hdr), out_errno) != 0) {
        set_err((char *)err_buf, err_cap, temp_path);
        rc = M2_ERR_IO;
        goto cleanup;
    }
    if (zonda_fsync(tmp_fd) != 0) {
        if (out_errno) *out_errno = errno;
        set_err((char *)err_buf, err_cap, temp_path);
        rc = M2_ERR_IO;
        goto cleanup;
    }
    if (zonda_close_fd(tmp_fd) != 0) {
        tmp_fd = ZONDA_INVALID_FD;
        if (out_errno) *out_errno = errno;
        set_err((char *)err_buf, err_cap, temp_path);
        rc = M2_ERR_IO;
        goto cleanup;
    }
    tmp_fd = ZONDA_INVALID_FD;

    if (zonda_rename_utf8(temp_path, dst_path) != 0) {
        if (out_errno) *out_errno = errno;
        set_err((char *)err_buf, err_cap, dst_path);
        rc = M2_ERR_IO;
        goto cleanup;
    }

    if (out_sample_count) *out_sample_count = total_pcm_bytes / 2ULL;
    // Temp file has been atomically published; do not unlink on success.
    free(temp_path);
    temp_path = NULL;

cleanup:
    if (pkt) av_packet_free(&pkt);
    if (decoded) av_frame_free(&decoded);
    whisper_resampler_free(&res);
    if (zonda_fd_valid(tmp_fd)) zonda_close_fd(tmp_fd);
    if (temp_path) {
        (void)zonda_unlink_utf8(temp_path);
        free(temp_path);
    }
    avcodec_free_context(&dec);
    avformat_close_input(&ictx);
    free(src_path);
    free(dst_path);
    return rc;
}

// ============================================================================
// Atomic assets/ staging: copy & FICLONE reflink (matching crates/zonda-media/src/import.rs)
// ============================================================================

static int verify_child_within_root(
    const char *root_canonical,
    const char *child_name,
    char **out_existing,
    char *err_buf,
    size_t err_cap,
    int32_t *out_errno
) {
    *out_existing = NULL;
    char *candidate = path_join2(root_canonical, child_name);
    if (!candidate) {
        set_err(err_buf, err_cap, "out of memory");
        return M2_ERR_IO;
    }
    zonda_file_id lst;
    if (zonda_lstat_utf8(candidate, &lst) != 0) {
        int e = errno;
        free(candidate);
        if (e == ENOENT) return M2_OK;
        if (out_errno) *out_errno = e;
        set_err(err_buf, err_cap, child_name);
        return M2_ERR_IO;
    }
    char *canon = zonda_realpath_utf8(candidate);
    if (!canon) {
        int e = errno;
        set_err(err_buf, err_cap, candidate);
        free(candidate);
        if (e == ENOENT) return M2_ERR_PATH_TRAVERSAL;
        if (out_errno) *out_errno = e;
        return M2_ERR_IO;
    }
    if (!path_is_within(canon, root_canonical)) {
        set_err(err_buf, err_cap, candidate);
        free(canon);
        free(candidate);
        return M2_ERR_PATH_TRAVERSAL;
    }
    free(candidate);
    *out_existing = canon;
    return M2_OK;
}

static int reject_symlink_child(
    const char *canonical_assets,
    const char *child_name,
    char *err_buf,
    size_t err_cap
) {
    char *candidate = path_join2(canonical_assets, child_name);
    if (!candidate) {
        set_err(err_buf, err_cap, "out of memory");
        return M2_ERR_IO;
    }
    zonda_file_id lst;
    if (zonda_lstat_utf8(candidate, &lst) == 0 && lst.is_symlink) {
        set_err(err_buf, err_cap, candidate);
        free(candidate);
        return M2_ERR_PATH_TRAVERSAL;
    }
    free(candidate);
    return M2_OK;
}

static int ensure_canonical_assets_dir(
    const char *canonical_project,
    char **out_assets,
    char *err_buf,
    size_t err_cap,
    int32_t *out_errno
) {
    *out_assets = NULL;
    int rc = reject_symlink_child(canonical_project, "assets", err_buf, err_cap);
    if (rc != M2_OK) return rc;

    char *existing = NULL;
    rc = verify_child_within_root(canonical_project, "assets", &existing, err_buf, err_cap, out_errno);
    if (rc != M2_OK) return rc;

    if (existing) {
        zonda_file_id st;
        if (zonda_stat_utf8(existing, &st) != 0 || !st.is_dir) {
            set_err(err_buf, err_cap, existing);
            free(existing);
            return M2_ERR_NOT_A_DIRECTORY;
        }
        *out_assets = existing;
        return M2_OK;
    }

    char *assets_dir = path_join2(canonical_project, "assets");
    if (!assets_dir) {
        set_err(err_buf, err_cap, "out of memory");
        return M2_ERR_IO;
    }
    if (step_mkdir(assets_dir) != 0 && errno != EEXIST) {
        int e = errno;
        if (out_errno) *out_errno = e;
        set_err(err_buf, err_cap, assets_dir);
        free(assets_dir);
        return M2_ERR_IO;
    }
    rc = reject_symlink_child(canonical_project, "assets", err_buf, err_cap);
    if (rc != M2_OK) {
        free(assets_dir);
        return rc;
    }
    char *canon = zonda_realpath_utf8(assets_dir);
    if (!canon) {
        int e = errno;
        if (out_errno) *out_errno = e;
        set_err(err_buf, err_cap, assets_dir);
        free(assets_dir);
        return M2_ERR_IO;
    }
    free(assets_dir);
    if (!path_is_within(canon, canonical_project)) {
        set_err(err_buf, err_cap, canon);
        free(canon);
        return M2_ERR_PATH_TRAVERSAL;
    }
    *out_assets = canon;
    return M2_OK;
}

static char *disambiguate_name(const char *file_name, const char *tag) {
    const char *dot = strrchr(file_name, '.');
    size_t nlen = strlen(file_name);
    size_t tlen = strlen(tag);
    if (dot && dot > file_name && dot[1] != '\0') {
        size_t stem_len = (size_t)(dot - file_name);
        size_t ext_len = strlen(dot + 1);
        char *out = malloc(stem_len + 1 + tlen + 1 + ext_len + 1);
        if (!out) return NULL;
        memcpy(out, file_name, stem_len);
        out[stem_len] = '-';
        memcpy(out + stem_len + 1, tag, tlen);
        out[stem_len + 1 + tlen] = '.';
        memcpy(out + stem_len + 1 + tlen + 1, dot + 1, ext_len);
        out[stem_len + 1 + tlen + 1 + ext_len] = '\0';
        return out;
    }
    char *out = malloc(nlen + 1 + tlen + 1);
    if (!out) return NULL;
    memcpy(out, file_name, nlen);
    out[nlen] = '-';
    memcpy(out + nlen + 1, tag, tlen);
    out[nlen + 1 + tlen] = '\0';
    return out;
}

static int resolve_destination_name(
    const char *canonical_assets,
    const char *requested_name,
    bool explicit_name,
    const char *sha256,
    char **out_target,
    bool *out_already_present,
    char *err_buf,
    size_t err_cap,
    int32_t *out_errno
) {
    *out_target = NULL;
    *out_already_present = false;

    int rc = reject_symlink_child(canonical_assets, requested_name, err_buf, err_cap);
    if (rc != M2_OK) return rc;

    char *existing = NULL;
    rc = verify_child_within_root(canonical_assets, requested_name, &existing, err_buf, err_cap, out_errno);
    if (rc != M2_OK) return rc;

    if (!existing) {
        *out_target = zonda_strdup(requested_name);
        return *out_target ? M2_OK : M2_ERR_IO;
    }

    zonda_file_id st;
    if (zonda_stat_utf8(existing, &st) != 0 || !st.is_reg) {
        free(existing);
        set_err(err_buf, err_cap, "existing asset path is not a regular file");
        return M2_ERR_INVALID_FIELD;
    }
    char existing_sha[65];
    rc = sha256_asset(existing, existing_sha, err_buf, err_cap, out_errno);
    free(existing);
    if (rc != M2_OK) return rc;

    if (strcmp(existing_sha, sha256) == 0) {
        *out_target = zonda_strdup(requested_name);
        *out_already_present = true;
        return *out_target ? M2_OK : M2_ERR_IO;
    }
    if (explicit_name) {
        set_err(err_buf, err_cap, "asset name already in use with different content");
        return M2_ERR_INVALID_FIELD;
    }

    char prefix[9];
    size_t plen = strlen(sha256);
    if (plen >= 8) {
        memcpy(prefix, sha256, 8);
        prefix[8] = '\0';
    } else {
        snprintf(prefix, sizeof(prefix), "copy");
    }

    char *disambig = disambiguate_name(requested_name, prefix);
    if (!disambig) {
        set_err(err_buf, err_cap, "out of memory");
        return M2_ERR_IO;
    }
    rc = reject_symlink_child(canonical_assets, disambig, err_buf, err_cap);
    if (rc != M2_OK) {
        free(disambig);
        return rc;
    }
    char *ex_dis = NULL;
    rc = verify_child_within_root(canonical_assets, disambig, &ex_dis, err_buf, err_cap, out_errno);
    if (rc != M2_OK) {
        free(disambig);
        return rc;
    }
    if (ex_dis) {
        zonda_file_id dst;
        bool ok = (zonda_stat_utf8(ex_dis, &dst) == 0 && dst.is_reg);
        char dis_sha[65];
        if (ok) {
            rc = sha256_asset(ex_dis, dis_sha, err_buf, err_cap, out_errno);
            if (rc != M2_OK) {
                free(ex_dis);
                free(disambig);
                return rc;
            }
            ok = (strcmp(dis_sha, sha256) == 0);
        }
        free(ex_dis);
        if (!ok) {
            free(disambig);
            set_err(err_buf, err_cap, "disambiguated asset name already in use with different content");
            return M2_ERR_INVALID_FIELD;
        }
        *out_already_present = true;
    }
    *out_target = disambig;
    return M2_OK;
}

static char *make_unique_asset_temp(const char *canonical_assets, const char *target_name) {
    uint64_t seq = atomic_fetch_add_explicit(&g_import_temp_counter, 1, memory_order_relaxed);
    size_t cap = strlen(target_name) + 64;
    char *tname = malloc(cap);
    if (!tname) return NULL;
    snprintf(
        tname,
        cap,
        ".%s.tmp.%u.%llu.%08x",
        target_name,
        (unsigned)zonda_getpid(),
        (unsigned long long)seq,
        rand_u32()
    );
    char *full = path_join2(canonical_assets, tname);
    free(tname);
    return full;
}

static int verify_staged_digest(
    const char *tmp_path,
    const char *expected_sha256,
    char *err_buf,
    size_t err_cap,
    int32_t *out_errno
) {
    char actual[65];
    int rc = sha256_asset(tmp_path, actual, err_buf, err_cap, out_errno);
    if (rc != M2_OK) {
        step_unlink(tmp_path);
        return rc;
    }
    if (strcmp(actual, expected_sha256) != 0) {
        step_unlink(tmp_path);
        set_err(err_buf, err_cap, actual);
        return M2_ERR_CHECKSUM_MISMATCH;
    }
    return M2_OK;
}

static int publish_staged_no_replace(
    const char *canonical_assets,
    const char *tmp_path,
    const char *requested_name,
    const char *initial_target,
    bool explicit_name,
    const char *expected_sha256,
    char **out_final_name,
    bool *out_created,
    char *err_buf,
    size_t err_cap,
    int32_t *out_errno
) {
    *out_final_name = NULL;
    *out_created = false;
    char *candidates[6] = { 0 };
    size_t count = 0;

    candidates[count++] = zonda_strdup(initial_target);
    if (!explicit_name) {
        char prefix[9];
        if (strlen(expected_sha256) >= 8) {
            memcpy(prefix, expected_sha256, 8);
            prefix[8] = '\0';
        } else {
            snprintf(prefix, sizeof(prefix), "copy");
        }
        char *d0 = disambiguate_name(requested_name, prefix);
        if (d0) {
            if (strcmp(d0, initial_target) != 0) {
                candidates[count++] = d0;
            } else {
                free(d0);
            }
        }
        for (unsigned s = 2; s <= 5 && count < 6; s++) {
            char tag[32];
            snprintf(tag, sizeof(tag), "%s-%u", prefix, s);
            char *dn = disambiguate_name(requested_name, tag);
            if (dn) candidates[count++] = dn;
        }
    }

    int rc = M2_ERR_INVALID_FIELD;
    set_err(err_buf, err_cap, "disambiguated asset name already in use with different content");

    for (size_t i = 0; i < count; i++) {
        const char *cand = candidates[i];
        if (!cand) continue;
        int srx = reject_symlink_child(canonical_assets, cand, err_buf, err_cap);
        if (srx != M2_OK) {
            rc = srx;
            goto done;
        }
        char *dst_path = path_join2(canonical_assets, cand);
        if (!dst_path) {
            set_err(err_buf, err_cap, "out of memory");
            rc = M2_ERR_IO;
            goto done;
        }
        if (step_link(tmp_path, dst_path) == 0) {
            *out_created = true;
            step_unlink(tmp_path);
            free(dst_path);
            *out_final_name = zonda_strdup(cand);
            rc = *out_final_name ? M2_OK : M2_ERR_IO;
            goto done;
        }
        int e = errno;
        if (e == EEXIST) {
            srx = reject_symlink_child(canonical_assets, cand, err_buf, err_cap);
            if (srx != M2_OK) {
                free(dst_path);
                rc = srx;
                goto done;
            }
            char *existing = NULL;
            srx = verify_child_within_root(canonical_assets, cand, &existing, err_buf, err_cap, out_errno);
            if (srx != M2_OK) {
                free(dst_path);
                rc = srx;
                goto done;
            }
            if (existing) {
                zonda_file_id est;
                char esha[65] = { 0 };
                bool is_file = zonda_stat_utf8(existing, &est) == 0 && est.is_reg;
                if (is_file) {
                    srx = sha256_asset(existing, esha, err_buf, err_cap, out_errno);
                    if (srx != M2_OK) {
                        free(existing);
                        free(dst_path);
                        rc = srx;
                        goto done;
                    }
                }
                if (is_file && strcmp(esha, expected_sha256) == 0) {
                    step_unlink(tmp_path);
                    free(existing);
                    free(dst_path);
                    *out_final_name = zonda_strdup(cand);
                    rc = *out_final_name ? M2_OK : M2_ERR_IO;
                    goto done;
                }
                free(existing);
            }
            free(dst_path);
            if (explicit_name) {
                set_err(err_buf, err_cap, "asset name already in use with different content");
                rc = M2_ERR_INVALID_FIELD;
                goto done;
            }
            continue;
        }
        if (e == EOPNOTSUPP || e == EPERM || e == ENOSYS) {
            zonda_file_id est;
            if (zonda_lstat_utf8(dst_path, &est) == 0) {
                free(dst_path);
                if (explicit_name) {
                    set_err(err_buf, err_cap, "asset name already in use with different content");
                    rc = M2_ERR_INVALID_FIELD;
                    goto done;
                }
                continue;
            }
            if (step_rename_new(tmp_path, dst_path) == 0) {
                *out_created = true;
                free(dst_path);
                *out_final_name = zonda_strdup(cand);
                rc = *out_final_name ? M2_OK : M2_ERR_IO;
                goto done;
            }
            e = errno;
            if (e == EEXIST) {
                free(dst_path);
                if (explicit_name) {
                    set_err(err_buf, err_cap, "asset name already in use with different content");
                    rc = M2_ERR_INVALID_FIELD;
                    goto done;
                }
                continue;
            }
        }
        if (out_errno) *out_errno = e;
        set_err(err_buf, err_cap, dst_path);
        free(dst_path);
        rc = M2_ERR_IO;
        goto done;
    }

done:
    if (rc != M2_OK) {
        step_unlink(tmp_path);
    }
    for (size_t i = 0; i < count; i++) free(candidates[i]);
    return rc;
}

// Copies `src_path` (regular file, read-only) into `<project_dir>/assets/` atomically.
// If `try_reflink != 0`, attempts Linux FICLONE instead of copying and returns M2_REFLINK_UNSUPPORTED
// if the filesystem rejects CoW clones (leaving zero temp files behind).
static int stage_asset_common(
    const uint8_t *proj_ptr,
    size_t proj_len,
    const uint8_t *src_ptr,
    size_t src_len,
    const uint8_t *req_ptr,
    size_t req_len,
    bool explicit_name,
    const uint8_t *sha_ptr,
    size_t sha_len,
    bool try_reflink,
    uint8_t *out_name,
    size_t out_name_cap,
    uint64_t *out_name_len,
    uint32_t *out_created,
    uint8_t *err_buf,
    size_t err_cap,
    int32_t *out_errno
) {
    if (out_errno) *out_errno = 0;
    if (out_name_len) *out_name_len = 0;
    if (out_created) *out_created = 0;

    if (has_forbidden_path_bytes_or_parent(proj_ptr, proj_len)
        || has_forbidden_path_bytes_or_parent(src_ptr, src_len))
    {
        set_err((char *)err_buf, err_cap, "path traversal rejected");
        return M2_ERR_PATH_TRAVERSAL;
    }
    if (sha_len != 64) {
        set_err((char *)err_buf, err_cap, "expected 64-char sha256 hex");
        return M2_ERR_INVALID_FIELD;
    }

    char *proj_path = dup_slice(proj_ptr, proj_len);
    char *src_path = dup_slice(src_ptr, src_len);
    char *req_name = dup_slice(req_ptr, req_len);
    char *sha256 = dup_slice(sha_ptr, sha_len);
    if (!proj_path || !src_path || !req_name || !sha256) {
        free(proj_path);
        free(src_path);
        free(req_name);
        free(sha256);
        set_err((char *)err_buf, err_cap, "out of memory");
        return M2_ERR_IO;
    }

    char *canonical_project = zonda_realpath_utf8(proj_path);
    if (!canonical_project) {
        if (out_errno) *out_errno = errno;
        set_err((char *)err_buf, err_cap, proj_path);
        free(proj_path);
        free(src_path);
        free(req_name);
        free(sha256);
        return M2_ERR_IO;
    }
    zonda_file_id pst;
    if (zonda_stat_utf8(canonical_project, &pst) != 0 || !pst.is_dir) {
        set_err((char *)err_buf, err_cap, canonical_project);
        free(canonical_project);
        free(proj_path);
        free(src_path);
        free(req_name);
        free(sha256);
        return M2_ERR_NOT_A_DIRECTORY;
    }

    char *canonical_assets = NULL;
    int rc = ensure_canonical_assets_dir(canonical_project, &canonical_assets, (char *)err_buf, err_cap, out_errno);
    free(canonical_project);
    if (rc != M2_OK) {
        free(proj_path);
        free(src_path);
        free(req_name);
        free(sha256);
        return rc;
    }

    char *target_name = NULL;
    bool already_present = false;
    rc = resolve_destination_name(
        canonical_assets, req_name, explicit_name, sha256,
        &target_name, &already_present, (char *)err_buf, err_cap, out_errno
    );
    if (rc != M2_OK) {
        free(canonical_assets);
        free(proj_path);
        free(src_path);
        free(req_name);
        free(sha256);
        return rc;
    }

    char *final_name = NULL;
    bool created = false;
    if (already_present) {
        final_name = target_name;
        target_name = NULL;
    } else {
        char *tmp_path = make_unique_asset_temp(canonical_assets, target_name);
        if (!tmp_path) {
            set_err((char *)err_buf, err_cap, "out of memory");
            rc = M2_ERR_IO;
        } else {
            zonda_fd_t src_fd = ZONDA_INVALID_FD;
            zonda_file_id sst;
            rc = open_regular_ro(src_path, &src_fd, &sst, (char *)err_buf, err_cap, out_errno);
            if (rc == M2_OK) {
#if ZONDA_REFLINK_CREATES_DST
                if (try_reflink) {
                    if (step_reflink(ZONDA_INVALID_FD, src_fd, tmp_path) == 0) {
                        zonda_fd_t cloned_fd = zonda_open_ro_nofollow(tmp_path, NULL);
                        if (!zonda_fd_valid(cloned_fd)) {
                            if (out_errno) *out_errno = errno;
                            set_err((char *)err_buf, err_cap, tmp_path);
                            rc = M2_ERR_IO;
                        } else {
                            if (step_fsync(cloned_fd) != 0) {
                                if (out_errno) *out_errno = errno;
                                set_err((char *)err_buf, err_cap, tmp_path);
                                rc = M2_ERR_IO;
                            }
                            if (step_close(cloned_fd) != 0 && rc == M2_OK) {
                                if (out_errno) *out_errno = errno;
                                set_err((char *)err_buf, err_cap, tmp_path);
                                rc = M2_ERR_IO;
                            }
                        }
                    } else {
                        int e = errno;
                        if (e == EOPNOTSUPP || e == ENOTSUP || e == EXDEV || e == EINVAL || e == ENOSYS
                            || e == ENOTTY || e == EBADF || e == EPERM || e == EACCES || e == EROFS)
                        {
                            rc = M2_REFLINK_UNSUPPORTED;
                        } else {
                            if (out_errno) *out_errno = e;
                            set_err((char *)err_buf, err_cap, tmp_path);
                            rc = M2_ERR_IO;
                        }
                    }
                    zonda_close_fd(src_fd);
                    if (rc != M2_OK) {
                        step_unlink(tmp_path);
                    }
                } else
#endif
                {
                    zonda_fd_t dst_fd = step_create(tmp_path);
                    if (!zonda_fd_valid(dst_fd)) {
                        if (out_errno) *out_errno = errno;
                        set_err((char *)err_buf, err_cap, tmp_path);
                        zonda_close_fd(src_fd);
                        rc = M2_ERR_IO;
                    } else if (try_reflink) {
                        if (step_reflink(dst_fd, src_fd, tmp_path) == 0) {
                            if (step_fsync(dst_fd) != 0) {
                                if (out_errno) *out_errno = errno;
                                set_err((char *)err_buf, err_cap, tmp_path);
                                rc = M2_ERR_IO;
                            }
                        } else {
                            int e = errno;
                            if (e == EOPNOTSUPP || e == ENOTSUP || e == EXDEV || e == EINVAL || e == ENOSYS
                                || e == ENOTTY || e == EBADF || e == EPERM || e == EACCES || e == EROFS)
                            {
                                rc = M2_REFLINK_UNSUPPORTED;
                            } else {
                                if (out_errno) *out_errno = e;
                                set_err((char *)err_buf, err_cap, tmp_path);
                                rc = M2_ERR_IO;
                            }
                        }
                        zonda_close_fd(src_fd);
                        if (step_close(dst_fd) != 0 && rc == M2_OK) {
                            if (out_errno) *out_errno = errno;
                            set_err((char *)err_buf, err_cap, tmp_path);
                            rc = M2_ERR_IO;
                        }
                        if (rc != M2_OK) {
                            step_unlink(tmp_path);
                        }
                    } else {
                        uint8_t buf[65536];
                        for (;;) {
                            int64_t n = step_read(src_fd, buf, sizeof(buf));
                            if (n < 0) {
                                if (errno == EINTR) continue;
                                if (out_errno) *out_errno = errno;
                                set_err((char *)err_buf, err_cap, src_path);
                                rc = M2_ERR_IO;
                                break;
                            }
                            if (n == 0) break;
                            if (write_all_fd(dst_fd, buf, (size_t)n, out_errno) != 0) {
                                set_err((char *)err_buf, err_cap, tmp_path);
                                rc = M2_ERR_IO;
                                break;
                            }
                        }
                        zonda_close_fd(src_fd);
                        if (rc == M2_OK && step_fsync(dst_fd) != 0) {
                            if (out_errno) *out_errno = errno;
                            set_err((char *)err_buf, err_cap, tmp_path);
                            rc = M2_ERR_IO;
                        }
                        if (step_close(dst_fd) != 0 && rc == M2_OK) {
                            if (out_errno) *out_errno = errno;
                            set_err((char *)err_buf, err_cap, tmp_path);
                            rc = M2_ERR_IO;
                        }
                        if (rc != M2_OK) {
                            step_unlink(tmp_path);
                        }
                    }
                }
            }

            if (rc == M2_OK) {
                rc = verify_staged_digest(tmp_path, sha256, (char *)err_buf, err_cap, out_errno);
            }
            if (rc == M2_OK) {
                rc = publish_staged_no_replace(
                    canonical_assets, tmp_path, req_name, target_name,
                    explicit_name, sha256, &final_name, &created, (char *)err_buf, err_cap, out_errno
                );
            }
            free(tmp_path);
        }
        free(target_name);
    }

    if (rc == M2_OK && final_name) {
        size_t flen = strlen(final_name);
        if (flen > out_name_cap) {
            set_err((char *)err_buf, err_cap, "output asset name buffer too small");
            rc = M2_ERR_IO;
        } else {
            memcpy(out_name, final_name, flen);
            if (out_name_len) *out_name_len = (uint64_t)flen;
            if (out_created) *out_created = created ? 1U : 0U;
        }
    }

    free(final_name);
    free(canonical_assets);
    free(proj_path);
    free(src_path);
    free(req_name);
    free(sha256);
    return rc;
}

int32_t m2_copy_into_assets(
    const uint8_t *proj_ptr, size_t proj_len,
    const uint8_t *src_ptr, size_t src_len,
    const uint8_t *req_ptr, size_t req_len,
    uint32_t explicit_name,
    const uint8_t *sha_ptr, size_t sha_len,
    uint8_t *out_name, size_t out_name_cap,
    uint64_t *out_name_len,
    uint32_t *out_created,
    uint8_t *err_buf, size_t err_cap,
    int32_t *out_errno
) {
    return stage_asset_common(
        proj_ptr, proj_len, src_ptr, src_len, req_ptr, req_len,
        explicit_name != 0, sha_ptr, sha_len, false,
        out_name, out_name_cap, out_name_len, out_created, err_buf, err_cap, out_errno
    );
}

int32_t m2_reflink_into_assets(
    const uint8_t *proj_ptr, size_t proj_len,
    const uint8_t *src_ptr, size_t src_len,
    const uint8_t *req_ptr, size_t req_len,
    uint32_t explicit_name,
    const uint8_t *sha_ptr, size_t sha_len,
    uint8_t *out_name, size_t out_name_cap,
    uint64_t *out_name_len,
    uint32_t *out_created,
    uint8_t *err_buf, size_t err_cap,
    int32_t *out_errno
) {
    return stage_asset_common(
        proj_ptr, proj_len, src_ptr, src_len, req_ptr, req_len,
        explicit_name != 0, sha_ptr, sha_len, true,
        out_name, out_name_cap, out_name_len, out_created, err_buf, err_cap, out_errno
    );
}

// Finds or makes `<canonical project>/assets/` and returns its canonical path.
int32_t m2_ensure_assets_dir(
    const uint8_t *proj_ptr, size_t proj_len,
    uint8_t *out_assets, size_t assets_cap,
    uint64_t *out_assets_len,
    uint8_t *err_buf, size_t err_cap,
    int32_t *out_errno
) {
    *out_errno = 0;
    *out_assets_len = 0;
    char *project = dup_slice(proj_ptr, proj_len);
    if (!project) {
        *out_errno = ENOMEM;
        return M2_ERR_IO;
    }
    char *assets = NULL;
    int rc = ensure_canonical_assets_dir(project, &assets, (char *)err_buf, err_cap, out_errno);
    free(project);
    if (rc != M2_OK) return rc;
    size_t len = strlen(assets);
    if (len > assets_cap) {
        *out_errno = ENAMETOOLONG;
        set_err((char *)err_buf, err_cap, assets);
        rc = M2_ERR_IO;
    } else {
        memcpy(out_assets, assets, len);
        *out_assets_len = (uint64_t)len;
    }
    free(assets);
    return rc;
}
