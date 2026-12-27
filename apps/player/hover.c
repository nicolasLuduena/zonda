// Smart Media hover preview decoder & audio playback:
// - Single active preview decoder thread (at most 1 decoder open at any time).
// - Downscales images and video frames directly to <= 480x360 off the UI thread (never allocating 4K RGBA).
// - Caps video preview playback to <= 30 fps and skips scaling dropped frames.
// - Muted by default; unmuting starts a single bounded-ring PipeWire stream (or silent clock when unheard)
//   that fades out and tears down immediately on mute or hover leave.
// - Opens all media strictly via source_open / decoding_open (media_open), rejecting playlists & named pipes.
#define _GNU_SOURCE
#include "source.h"

#include <limits.h>
#include <math.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>
#ifdef __GLIBC__
#include <malloc.h>
#endif

#include <libswscale/swscale.h>
#include <pipewire/pipewire.h>
#include <spa/param/audio/format-utils.h>

// Host GPU upload hooks from Blood's Linux window host (same as decode.c and shell_linux.c).
uint64_t blood_linux_upload_external_yuv420(
    uint64_t host, uint64_t slot, const uint8_t *const planes[3], const uint32_t strides[3], uint32_t w, uint32_t h);
uint64_t blood_ui_upload_external_pixels(
    uint64_t host, uint64_t slot, const uint8_t *pixels, uint64_t pixels_len,
    uint64_t w, uint64_t h, uint64_t row_bytes, uint64_t order);

// Hard guardrails (never exceeded regardless of caller arguments).
#define HOVER_MAX_W 480u
#define HOVER_MAX_H 360u
#define HOVER_MAX_FPS 30u
#define HOVER_DECODER_THREADS 2
#define HOVER_MAX_IMAGE_FILE_BYTES (32uLL * 1024uLL * 1024uLL)
#define HOVER_MAX_SOURCE_PIXELS (36uLL * 1000uLL * 1000uLL)
#define HOVER_WAVE_BARS 64u
#define HOVER_MAX_WAVE_SECONDS 120
#define HOVER_WAVE_BUDGET_NS 400000000uLL
#define HOVER_AUDIO_RING_FRAMES SOUND_RATE // 1 second of 48 kHz stereo f32 (~384 KB)
#define HOVER_AUDIO_FADE 240u              // ~5 ms fade-out on stop/mute
#define HOVER_AUDIO_STEP_NS 10000000L
#define HOVER_AUDIO_TAIL_NS 60000000L
#define HOVER_AUDIO_PATIENCE 300
#define HOVER_TRASH_CAP 8

enum {
    HOVER_KIND_NONE = 0,
    HOVER_KIND_IMAGE = 1,
    HOVER_KIND_VIDEO = 2,
    HOVER_KIND_AUDIO = 3,
};

enum {
    HOVER_STATE_IDLE = 0,
    HOVER_STATE_LOADING = 1,
    HOVER_STATE_READY = 2,
    HOVER_STATE_FAILED = 3,
};

enum {
    HOVER_FRAME_NONE = 0,
    HOVER_FRAME_YUV420 = 1,
    HOVER_FRAME_RGBA = 2,
};

typedef struct {
    int fmt;
    AVFrame *yuv;
    uint8_t *rgba;
    uint32_t w, h;
    uint64_t bytes;
    uint64_t seq;
} HoverFrame;

typedef struct { bool transpose, reverse_columns, reverse_rows; } HoverTurn;

// ---- Bounded-memory streaming audio playback (created only while unmuted)

typedef struct {
    _Atomic int held;
    _Atomic bool stop;
    _Atomic bool faded;
    _Atomic uint64_t write_pos;
    _Atomic uint64_t read_pos;
    _Atomic uint64_t played_frames;
    float *ring; // HOVER_AUDIO_RING_FRAMES * 2 floats
    uint32_t gain;
    float volume;
    bool heard;
    bool loop;
    int64_t start_sample;
    int64_t duration_samples;
    uint64_t owner_job;
    char path[PATH_MAX];
    struct pw_stream *stream;
} HoverAudio;

// ---- Single global hover preview state

static struct {
    pthread_mutex_t mu;
    pthread_cond_t cv;
    bool sync_init;
    bool worker_started;
    bool quit;
    pthread_t worker;

    _Atomic uint64_t job;
    _Atomic uint64_t active_decoders;
    _Atomic uint64_t active_audio;
    _Atomic uint64_t buffer_bytes;
    _Atomic uint64_t frames_emitted;
    _Atomic uint64_t frames_dropped_fps;

    // Protected by mu:
    char path[PATH_MAX];
    uint32_t kind;
    uint32_t max_w, max_h, max_fps;
    bool heard;
    bool muted;
    uint64_t state;
    int has_audio; // -1 unknown, 0 no, 1 yes
    int64_t duration_ticks;
    int64_t video_pts_ticks;
    uint64_t progress_bp; // 0..10000
    uint32_t out_w, out_h;
    uint64_t next_seq;
    bool ready_fresh;
    HoverFrame ready;
    HoverFrame trash[HOVER_TRASH_CAP];
    int trashed;

    bool wave_ready;
    uint32_t wave_len;
    float wave[HOVER_WAVE_BARS];

    // Owned exclusively by UI thread:
    HoverFrame shown;
    HoverAudio *audio;
} H;

static pthread_once_t H_once = PTHREAD_ONCE_INIT;

static void hover_sync_init(void) {
    pthread_mutex_init(&H.mu, NULL);
    pthread_condattr_t attr;
    pthread_condattr_init(&attr);
    pthread_condattr_setclock(&attr, CLOCK_MONOTONIC);
    pthread_cond_init(&H.cv, &attr);
    pthread_condattr_destroy(&attr);
    H.sync_init = true;
}

static void frame_free(HoverFrame *f) {
    if (f->bytes > 0) {
        atomic_fetch_sub_explicit(&H.buffer_bytes, f->bytes, memory_order_relaxed);
    }
    av_frame_free(&f->yuv);
    free(f->rgba);
    *f = (HoverFrame){ 0 };
}

static void trash_push_locked(HoverFrame *f) {
    if (f->fmt == HOVER_FRAME_NONE) return;
    if (H.trashed < HOVER_TRASH_CAP) {
        H.trash[H.trashed++] = *f;
        *f = (HoverFrame){ 0 };
    } else {
        frame_free(f);
    }
}

static void trash_drain_unlocked(HoverFrame *items, int count) {
    for (int i = 0; i < count; i++) frame_free(&items[i]);
}

static uint64_t yuv_frame_bytes(const AVFrame *f) {
    if (!f || f->width <= 0 || f->height <= 0) return 0;
    uint64_t w = (uint64_t)f->width, h = (uint64_t)f->height;
    uint64_t cw = (w + 1u) / 2u, ch = (h + 1u) / 2u;
    uint64_t l0 = f->linesize[0] > 0 ? (uint64_t)f->linesize[0] : w;
    uint64_t l1 = f->linesize[1] > 0 ? (uint64_t)f->linesize[1] : cw;
    uint64_t l2 = f->linesize[2] > 0 ? (uint64_t)f->linesize[2] : cw;
    return l0 * h + l1 * ch + l2 * ch;
}

static bool hover_gone(const void *who, uint64_t job) {
    (void)who;
    return atomic_load_explicit(&H.job, memory_order_acquire) != job;
}

static bool valid_yuv420(const AVFrame *f) {
    if (!f || f->width <= 0 || f->height <= 0) return false;
    int cw = (f->width + 1) / 2;
    return f->data[0] && f->data[1] && f->data[2] &&
        f->linesize[0] >= f->width && f->linesize[1] >= cw && f->linesize[2] >= cw;
}

static bool dominates_i64(int64_t m0, int64_t m1, int64_t n0, int64_t n1) {
    int64_t a = llabs(m0), b = llabs(m1), c = llabs(n0), d = llabs(n1);
    int64_t least = a < b ? a : b, worst = c > d ? c : d;
    return least > 0 && worst * 64 <= least;
}

static HoverTurn hover_turned_by(const AVStream *st) {
    const AVPacketSideData *sd = av_packet_side_data_get(
        st->codecpar->coded_side_data, st->codecpar->nb_coded_side_data, AV_PKT_DATA_DISPLAYMATRIX);
    int32_t m[5];
    if (!sd || !sd->data || sd->size < sizeof(m)) return (HoverTurn){ 0 };
    memcpy(m, sd->data, sizeof(m));
    if (dominates_i64(m[0], m[4], m[1], m[3])) return (HoverTurn){ false, m[0] < 0, m[4] < 0 };
    if (dominates_i64(m[1], m[3], m[0], m[4])) return (HoverTurn){ true, m[1] < 0, m[3] < 0 };
    return (HoverTurn){ 0 };
}

static void hover_turn_plane(uint8_t *to, int to_stride, const uint8_t *from, int stride, int w, int h, HoverTurn t) {
    int out_h = t.transpose ? w : h;
    if (t.transpose) {
        for (int y = 0; y < out_h; y++) {
            int x = t.reverse_columns ? w - 1 - y : y;
            for (int k = 0; k < h; k++) {
                to[(ptrdiff_t)y * to_stride + (t.reverse_rows ? h - 1 - k : k)] = from[(ptrdiff_t)k * stride + x];
            }
        }
    } else {
        for (int y = 0; y < h; y++) {
            const uint8_t *row = from + (ptrdiff_t)(t.reverse_rows ? h - 1 - y : y) * stride;
            uint8_t *out = to + (ptrdiff_t)y * to_stride;
            if (!t.reverse_columns) memcpy(out, row, (size_t)w);
            else for (int x = 0; x < w; x++) out[w - 1 - x] = row[x];
        }
    }
}

static void fit_dims(uint32_t src_w, uint32_t src_h, uint32_t max_w, uint32_t max_h, bool even, uint32_t *out_w, uint32_t *out_h) {
    if (src_w == 0 || src_h == 0) {
        *out_w = even ? 2u : 1u;
        *out_h = even ? 2u : 1u;
        return;
    }
    double sx = (double)max_w / (double)src_w;
    double sy = (double)max_h / (double)src_h;
    double k = sx < sy ? sx : sy;
    if (k > 1.0) k = 1.0; // never upscale tiny sources beyond their native pixels
    uint32_t w = (uint32_t)llround((double)src_w * k);
    uint32_t h = (uint32_t)llround((double)src_h * k);
    if (w < 1u) w = 1u;
    if (h < 1u) h = 1u;
    if (w > max_w) w = max_w;
    if (h > max_h) h = max_h;
    if (even) {
        w &= ~1u;
        h &= ~1u;
        if (w < 2u) w = 2u;
        if (h < 2u) h = 2u;
    }
    *out_w = w;
    *out_h = h;
}

static int64_t format_duration_ticks(const Source *s) {
    if (!s->fmt) return 0;
    const AVStream *st = s->fmt->streams[s->stream];
    if (st->duration > 0 && st->time_base.num > 0 && st->time_base.den > 0) {
        __int128 t = (__int128)st->duration * st->time_base.num * TICKS / st->time_base.den;
        if (t > 0 && t <= INT64_MAX) return (int64_t)t;
    }
    if (s->fmt->duration > 0) {
        __int128 t = (__int128)s->fmt->duration * TICKS / AV_TIME_BASE;
        if (t > 0 && t <= INT64_MAX) return (int64_t)t;
    }
    return 0;
}

static AVFrame *alloc_yuv420(uint32_t w, uint32_t h) {
    AVFrame *f = av_frame_alloc();
    if (!f) return NULL;
    f->format = AV_PIX_FMT_YUV420P;
    f->width = (int)w;
    f->height = (int)h;
    f->colorspace = AVCOL_SPC_BT709;
    f->color_range = AVCOL_RANGE_MPEG;
    if (av_frame_get_buffer(f, 32) < 0 || !valid_yuv420(f)) {
        av_frame_free(&f);
        return NULL;
    }
    return f;
}

// Normalizes deprecated YUVJ* formats to standard YUV + JPEG color range before swscale.
static enum AVPixelFormat clean_pix_fmt(enum AVPixelFormat fmt, enum AVColorRange *range) {
    switch (fmt) {
        case AV_PIX_FMT_YUVJ420P: *range = AVCOL_RANGE_JPEG; return AV_PIX_FMT_YUV420P;
        case AV_PIX_FMT_YUVJ422P: *range = AVCOL_RANGE_JPEG; return AV_PIX_FMT_YUV422P;
        case AV_PIX_FMT_YUVJ444P: *range = AVCOL_RANGE_JPEG; return AV_PIX_FMT_YUV444P;
        case AV_PIX_FMT_YUVJ440P: *range = AVCOL_RANGE_JPEG; return AV_PIX_FMT_YUV440P;
        case AV_PIX_FMT_YUVJ411P: *range = AVCOL_RANGE_JPEG; return AV_PIX_FMT_YUV411P;
        default: return fmt;
    }
}

static AVFrame *scale_to_yuv420(struct SwsContext **sws, AVFrame *in, uint32_t scale_w, uint32_t scale_h, HoverTurn turn) {
    if (!in || in->width <= 0 || in->height <= 0) return NULL;
    AVFrame *scaled = alloc_yuv420(scale_w, scale_h);
    if (!scaled) return NULL;
    enum AVColorRange src_range = in->color_range;
    enum AVPixelFormat src_fmt = clean_pix_fmt((enum AVPixelFormat)in->format, &src_range);
    *sws = sws_getCachedContext(*sws, in->width, in->height, src_fmt,
        (int)scale_w, (int)scale_h, AV_PIX_FMT_YUV420P, SWS_BILINEAR, NULL, NULL, NULL);
    if (!*sws) { av_frame_free(&scaled); return NULL; }
    int src_cs = (in->colorspace == AVCOL_SPC_BT470BG || in->colorspace == AVCOL_SPC_SMPTE170M)
        ? SWS_CS_ITU601 : SWS_CS_ITU709;
    int full_in = src_range == AVCOL_RANGE_JPEG ? 1 : 0;
    sws_setColorspaceDetails(*sws, sws_getCoefficients(src_cs), full_in,
        sws_getCoefficients(SWS_CS_ITU709), 0, 0, 1 << 16, 1 << 16);
    if (sws_scale(*sws, (const uint8_t *const *)in->data, in->linesize, 0, in->height,
                  scaled->data, scaled->linesize) <= 0 || !valid_yuv420(scaled)) {
        av_frame_free(&scaled);
        return NULL;
    }
    if (!turn.transpose && !turn.reverse_columns && !turn.reverse_rows) return scaled;
    uint32_t out_w = turn.transpose ? scale_h : scale_w;
    uint32_t out_h = turn.transpose ? scale_w : scale_h;
    AVFrame *rot = alloc_yuv420(out_w, out_h);
    if (!rot) { av_frame_free(&scaled); return NULL; }
    for (int p = 0; p < 3; p++) {
        int pw = p ? (scaled->width + 1) / 2 : scaled->width;
        int ph = p ? (scaled->height + 1) / 2 : scaled->height;
        hover_turn_plane(rot->data[p], rot->linesize[p], scaled->data[p], scaled->linesize[p], pw, ph, turn);
    }
    av_frame_free(&scaled);
    return rot;
}

static uint8_t *scale_to_rgba(struct SwsContext **sws, AVFrame *in, uint32_t out_w, uint32_t out_h) {
    if (!in || in->width <= 0 || in->height <= 0 || out_w == 0 || out_h == 0) return NULL;
    size_t stride = (size_t)out_w * 4u;
    size_t total = stride * (size_t)out_h;
    uint8_t *rgba = malloc(total);
    if (!rgba) return NULL;
    enum AVColorRange src_range = in->color_range;
    enum AVPixelFormat src_fmt = clean_pix_fmt((enum AVPixelFormat)in->format, &src_range);
    *sws = sws_getCachedContext(*sws, in->width, in->height, src_fmt,
        (int)out_w, (int)out_h, AV_PIX_FMT_RGBA, SWS_BILINEAR, NULL, NULL, NULL);
    if (!*sws) { free(rgba); return NULL; }
    int src_cs = (in->colorspace == AVCOL_SPC_BT470BG || in->colorspace == AVCOL_SPC_SMPTE170M)
        ? SWS_CS_ITU601 : SWS_CS_ITU709;
    int full_in = src_range == AVCOL_RANGE_JPEG ? 1 : 0;
    sws_setColorspaceDetails(*sws, sws_getCoefficients(src_cs), full_in,
        sws_getCoefficients(SWS_CS_ITU709), 1, 0, 1 << 16, 1 << 16);
    uint8_t *dst_data[4] = { rgba, NULL, NULL, NULL };
    int dst_linesize[4] = { (int)stride, 0, 0, 0 };
    if (sws_scale(*sws, (const uint8_t *const *)in->data, in->linesize, 0, in->height,
                  dst_data, dst_linesize) <= 0) {
        free(rgba);
        return NULL;
    }
    return rgba;
}

static void sleep_until_ns_or_job_change(uint64_t job, uint64_t target_ns) {
    pthread_mutex_lock(&H.mu);
    while (!H.quit && atomic_load_explicit(&H.job, memory_order_acquire) == job) {
        uint64_t now = mono_ns();
        if (now >= target_ns) break;
        struct timespec ts = { .tv_sec = (time_t)(target_ns / 1000000000uLL), .tv_nsec = (long)(target_ns % 1000000000uLL) };
        pthread_cond_timedwait(&H.cv, &H.mu, &ts);
    }
    pthread_mutex_unlock(&H.mu);
}

static void publish_frame(uint64_t job, HoverFrame f, int64_t pts_ticks, int64_t duration_ticks) {
    HoverFrame trash[HOVER_TRASH_CAP];
    int trashed = 0;
    pthread_mutex_lock(&H.mu);
    if (atomic_load_explicit(&H.job, memory_order_acquire) == job && !H.quit) {
        trash_push_locked(&H.ready);
        H.next_seq++;
        f.seq = H.next_seq;
        H.ready = f;
        H.ready_fresh = true;
        H.out_w = f.w;
        H.out_h = f.h;
        H.state = HOVER_STATE_READY;
        H.video_pts_ticks = pts_ticks;
        if (duration_ticks > 0) {
            int64_t clamped = pts_ticks < 0 ? 0 : pts_ticks > duration_ticks ? duration_ticks : pts_ticks;
            H.progress_bp = (uint64_t)((__int128)clamped * 10000 / duration_ticks);
        }
        atomic_fetch_add_explicit(&H.frames_emitted, 1, memory_order_relaxed);
        f = (HoverFrame){ 0 };
    }
    trashed = H.trashed;
    if (trashed > 0) {
        memcpy(trash, H.trash, (size_t)trashed * sizeof(HoverFrame));
        H.trashed = 0;
    }
    pthread_mutex_unlock(&H.mu);
    if (f.fmt != HOVER_FRAME_NONE) frame_free(&f);
    trash_drain_unlocked(trash, trashed);
}

static void mark_failed(uint64_t job) {
    pthread_mutex_lock(&H.mu);
    if (atomic_load_explicit(&H.job, memory_order_acquire) == job && H.state != HOVER_STATE_READY) {
        H.state = HOVER_STATE_FAILED;
    }
    pthread_mutex_unlock(&H.mu);
}

// ---- Job runners (all execute on the single background hover worker thread)

static void run_image_job(uint64_t job, const char *path, uint32_t max_w, uint32_t max_h) {
    struct stat st;
    if (stat(path, &st) != 0 || !S_ISREG(st.st_mode) || st.st_size <= 0 || (uint64_t)st.st_size > HOVER_MAX_IMAGE_FILE_BYTES) {
        mark_failed(job);
        return;
    }
    Source src = { .gone = hover_gone, .who = &H, .job = job };
    if (!source_open(&src, path, AVMEDIA_TYPE_VIDEO, HOVER_DECODER_THREADS)) {
        mark_failed(job);
        return;
    }
    atomic_store_explicit(&H.active_decoders, 1, memory_order_relaxed);

    uint64_t src_pixels = (uint64_t)(src.dec->width > 0 ? src.dec->width : 0) * (uint64_t)(src.dec->height > 0 ? src.dec->height : 0);
    bool ok = src_pixels > 0 && src_pixels <= HOVER_MAX_SOURCE_PIXELS;
    AVFrame *raw = ok ? av_frame_alloc() : NULL;
    struct SwsContext *sws = NULL;
    if (ok && raw && source_next(&src, raw) && !hover_gone(&H, job)) {
        uint32_t out_w = 0, out_h = 0;
        fit_dims((uint32_t)raw->width, (uint32_t)raw->height, max_w, max_h, false, &out_w, &out_h);
        uint8_t *rgba = scale_to_rgba(&sws, raw, out_w, out_h);
        av_frame_unref(raw);
        if (rgba) {
            uint64_t bytes = (uint64_t)out_w * (uint64_t)out_h * 4uLL;
            atomic_fetch_add_explicit(&H.buffer_bytes, bytes, memory_order_relaxed);
            HoverFrame f = { .fmt = HOVER_FRAME_RGBA, .rgba = rgba, .w = out_w, .h = out_h, .bytes = bytes };
            publish_frame(job, f, 0, 0);
        } else {
            ok = false;
        }
    } else {
        ok = false;
    }
    sws_freeContext(sws);
    av_frame_free(&raw);
    source_close(&src);
    atomic_store_explicit(&H.active_decoders, 0, memory_order_relaxed);
    if (!ok) mark_failed(job);
}

static void run_video_job(uint64_t job, const char *path, uint32_t max_w, uint32_t max_h, uint32_t max_fps) {
    Source src = { .gone = hover_gone, .who = &H, .job = job };
    if (!source_open(&src, path, AVMEDIA_TYPE_VIDEO, HOVER_DECODER_THREADS)) {
        mark_failed(job);
        return;
    }
    atomic_store_explicit(&H.active_decoders, 1, memory_order_relaxed);

    bool has_audio = av_find_best_stream(src.fmt, AVMEDIA_TYPE_AUDIO, -1, -1, NULL, 0) >= 0;
    int64_t duration_ticks = format_duration_ticks(&src);
    const AVStream *st = src.fmt->streams[src.stream];
    HoverTurn turn = hover_turned_by(st);
    AVRational sar = av_guess_sample_aspect_ratio(src.fmt, (AVStream *)st, NULL);
    if (sar.num <= 0 || sar.den <= 0) sar = (AVRational){ 1, 1 };
    uint32_t disp_w = (uint32_t)(((uint64_t)src.dec->width * (uint64_t)sar.num + (uint64_t)sar.den / 2) / (uint64_t)sar.den);
    uint32_t disp_h = (uint32_t)src.dec->height;
    if (disp_w < 2u) disp_w = 2u;
    if (disp_h < 2u) disp_h = 2u;
    if (turn.transpose) { uint32_t tmp = disp_w; disp_w = disp_h; disp_h = tmp; }
    uint32_t out_w = 0, out_h = 0;
    fit_dims(disp_w, disp_h, max_w, max_h, true, &out_w, &out_h);
    uint32_t scale_w = turn.transpose ? out_h : out_w;
    uint32_t scale_h = turn.transpose ? out_w : out_h;

    pthread_mutex_lock(&H.mu);
    if (atomic_load_explicit(&H.job, memory_order_acquire) == job) {
        H.has_audio = has_audio ? 1 : 0;
        H.duration_ticks = duration_ticks;
    }
    pthread_mutex_unlock(&H.mu);

    AVRational rate = st->avg_frame_rate;
    int64_t step = rate.num > 0 && rate.den > 0 ? av_rescale(TICKS, rate.den, rate.num) : TICKS / 30;
    if (step <= 0) step = TICKS / 30;
    int64_t min_interval = TICKS / (int64_t)max_fps;

    AVFrame *raw = av_frame_alloc();
    struct SwsContext *sws = NULL;
    bool any_emitted_ever = false;
    bool ok = raw != NULL;

    while (ok && !hover_gone(&H, job)) {
        bool any = false;
        int64_t last_pts = 0;
        int64_t last_emitted_pts = INT64_MIN;
        uint64_t wall_origin_ns = 0;
        int64_t pts_origin_ticks = 0;
        uint64_t loop_frames = 0;

        while (!hover_gone(&H, job)) {
            if (!source_next(&src, raw)) break;
            int64_t pts = 0;
            if (!frame_time(&src, raw, any, last_pts, step, &pts)) {
                av_frame_unref(raw);
                break;
            }
            any = true;
            last_pts = pts;

            // Enforce strict <= max_fps cap: skip scaling frames closer than min_interval.
            if (last_emitted_pts != INT64_MIN && pts - last_emitted_pts < min_interval) {
                atomic_fetch_add_explicit(&H.frames_dropped_fps, 1, memory_order_relaxed);
                av_frame_unref(raw);
                continue;
            }

            AVFrame *scaled = scale_to_yuv420(&sws, raw, scale_w, scale_h, turn);
            av_frame_unref(raw);
            if (!scaled) continue;

            if (loop_frames == 0) {
                wall_origin_ns = mono_ns();
                pts_origin_ticks = pts;
            } else {
                int64_t delta_ticks = pts - pts_origin_ticks;
                if (delta_ticks > 0) {
                    uint64_t due_ns = wall_origin_ns + (uint64_t)((__int128)delta_ticks * 1000000000uLL / TICKS);
                    sleep_until_ns_or_job_change(job, due_ns);
                    if (hover_gone(&H, job)) {
                        av_frame_free(&scaled);
                        break;
                    }
                }
            }

            uint64_t bytes = yuv_frame_bytes(scaled);
            atomic_fetch_add_explicit(&H.buffer_bytes, bytes, memory_order_relaxed);
            HoverFrame f = { .fmt = HOVER_FRAME_YUV420, .yuv = scaled, .w = (uint32_t)scaled->width, .h = (uint32_t)scaled->height, .bytes = bytes };
            publish_frame(job, f, pts, duration_ticks);
            last_emitted_pts = pts;
            loop_frames++;
            any_emitted_ever = true;
        }

        if (hover_gone(&H, job)) break;
        if (!any_emitted_ever || loop_frames == 0) {
            ok = false;
            break;
        }
        // Single-frame video (e.g. still MP4): stay on the shown frame without spinning CPU.
        if (loop_frames == 1) {
            pthread_mutex_lock(&H.mu);
            while (!H.quit && atomic_load_explicit(&H.job, memory_order_acquire) == job) {
                pthread_cond_wait(&H.cv, &H.mu);
            }
            pthread_mutex_unlock(&H.mu);
            break;
        }
        // Wait out the last frame's interval before looping back to the beginning.
        sleep_until_ns_or_job_change(job, mono_ns() + (uint64_t)((__int128)min_interval * 1000000000uLL / TICKS));
        if (hover_gone(&H, job)) break;
        if (!source_seek(&src, 0)) {
            source_close(&src);
            if (!source_open(&src, path, AVMEDIA_TYPE_VIDEO, HOVER_DECODER_THREADS)) {
                ok = false;
                break;
            }
        }
    }

    sws_freeContext(sws);
    av_frame_free(&raw);
    source_close(&src);
    atomic_store_explicit(&H.active_decoders, 0, memory_order_relaxed);
    if (!ok && !any_emitted_ever) mark_failed(job);
}

typedef struct {
    float peaks[HOVER_WAVE_BARS];
    int64_t total_samples;
    int64_t seen_samples;
    uint64_t deadline_ns;
    uint64_t job;
} WaveAcc;

static bool wave_sink(void *to, float *stereo, int64_t frames) {
    WaveAcc *acc = to;
    if (hover_gone(&H, acc->job)) return false;
    if (mono_ns() > acc->deadline_ns) return false;
    int64_t denom = acc->total_samples > 0 ? acc->total_samples : (int64_t)SOUND_RATE * 10;
    for (int64_t i = 0; i < frames; i++) {
        float l = fabsf(stereo[i * 2]);
        float r = fabsf(stereo[i * 2 + 1]);
        float p = l > r ? l : r;
        if (!isfinite(p)) p = 0.0f;
        int64_t pos = acc->seen_samples + i;
        uint32_t bucket = (uint32_t)(((__int128)pos * HOVER_WAVE_BARS) / denom);
        if (bucket >= HOVER_WAVE_BARS) bucket = HOVER_WAVE_BARS - 1u;
        if (p > acc->peaks[bucket]) acc->peaks[bucket] = p;
    }
    acc->seen_samples += frames;
    return acc->seen_samples < (int64_t)HOVER_MAX_WAVE_SECONDS * SOUND_RATE;
}

static void run_audio_job(uint64_t job, const char *path) {
    WaveAcc acc = { .job = job, .deadline_ns = mono_ns() + HOVER_WAVE_BUDGET_NS };
    Decoding d = {
        .src = { .gone = hover_gone, .who = &H, .job = job },
        .from = 0,
        .until = (int64_t)HOVER_MAX_WAVE_SECONDS * SOUND_RATE,
        .sink = wave_sink,
        .to = &acc,
    };
    if (!decoding_open(&d, path)) {
        mark_failed(job);
        return;
    }
    atomic_store_explicit(&H.active_decoders, 1, memory_order_relaxed);
    int64_t duration_ticks = format_duration_ticks(&d.src);
    int64_t cap_ticks = (int64_t)HOVER_MAX_WAVE_SECONDS * TICKS;
    int64_t wave_ticks = duration_ticks > 0 && duration_ticks < cap_ticks ? duration_ticks : cap_ticks;
    acc.total_samples = wave_ticks / SAMPLE_TICKS;
    if (acc.total_samples < (int64_t)HOVER_WAVE_BARS) acc.total_samples = HOVER_WAVE_BARS;

    AVFrame *f = av_frame_alloc();
    if (f) {
        Decoded r = MORE;
        while (r == MORE && !hover_gone(&H, job)) {
            r = decoding_step(&d, f);
            av_frame_unref(f);
        }
        if (r == ENDED && !hover_gone(&H, job)) decoding_flush(&d);
        av_frame_free(&f);
    }
    decoding_close(&d);
    atomic_store_explicit(&H.active_decoders, 0, memory_order_relaxed);

    if (hover_gone(&H, job)) return;
    if (acc.seen_samples <= 0) {
        mark_failed(job);
        return;
    }
    // If file ended shorter than estimated duration, remap / keep peaks normalized.
    float peak_max = 0.0f;
    for (uint32_t i = 0; i < HOVER_WAVE_BARS; i++) {
        if (acc.peaks[i] > peak_max) peak_max = acc.peaks[i];
    }
    if (peak_max > 0.0001f) {
        for (uint32_t i = 0; i < HOVER_WAVE_BARS; i++) {
            float v = acc.peaks[i] / peak_max;
            acc.peaks[i] = v > 1.0f ? 1.0f : v;
        }
    }
    int64_t final_dur = duration_ticks > 0 ? duration_ticks : acc.seen_samples * SAMPLE_TICKS;

    pthread_mutex_lock(&H.mu);
    if (atomic_load_explicit(&H.job, memory_order_acquire) == job) {
        memcpy(H.wave, acc.peaks, sizeof(H.wave));
        H.wave_len = HOVER_WAVE_BARS;
        H.wave_ready = true;
        H.has_audio = 1;
        H.duration_ticks = final_dur;
        H.state = HOVER_STATE_READY;
    }
    pthread_mutex_unlock(&H.mu);
}

static void *hover_worker_main(void *arg) {
    (void)arg;
    uint64_t done_job = 0;
    pthread_mutex_lock(&H.mu);
    while (!H.quit) {
        HoverFrame trash[HOVER_TRASH_CAP];
        int trashed = H.trashed;
        if (trashed > 0) {
            memcpy(trash, H.trash, (size_t)trashed * sizeof(HoverFrame));
            H.trashed = 0;
        }
        uint64_t cur = atomic_load_explicit(&H.job, memory_order_acquire);
        bool has_work = cur != done_job && H.path[0] != 0 && H.kind != HOVER_KIND_NONE;
        if (!has_work && trashed == 0) {
            pthread_cond_wait(&H.cv, &H.mu);
            continue;
        }
        char path[PATH_MAX];
        uint32_t kind = H.kind, max_w = H.max_w, max_h = H.max_h, max_fps = H.max_fps;
        if (has_work) {
            memcpy(path, H.path, sizeof(path));
            done_job = cur;
        } else {
            path[0] = 0;
        }
        pthread_mutex_unlock(&H.mu);

        if (trashed > 0) trash_drain_unlocked(trash, trashed);
        if (has_work) {
            if (kind == HOVER_KIND_IMAGE) run_image_job(cur, path, max_w, max_h);
            else if (kind == HOVER_KIND_VIDEO) run_video_job(cur, path, max_w, max_h, max_fps);
            else if (kind == HOVER_KIND_AUDIO) run_audio_job(cur, path);
        }
#ifdef __GLIBC__
        if (!has_work || atomic_load_explicit(&H.job, memory_order_acquire) != cur) {
            malloc_trim(0);
        }
#endif

        pthread_mutex_lock(&H.mu);
    }
    HoverFrame trash[HOVER_TRASH_CAP];
    int trashed = H.trashed;
    if (trashed > 0) {
        memcpy(trash, H.trash, (size_t)trashed * sizeof(HoverFrame));
        H.trashed = 0;
    }
    HoverFrame ready = H.ready;
    H.ready = (HoverFrame){ 0 };
    pthread_mutex_unlock(&H.mu);
    trash_drain_unlocked(trash, trashed);
    frame_free(&ready);
    return NULL;
}

// ---- Hover audio playback thread (spawned ONLY when unmuted, stopped immediately on mute/leave)

static void audio_let_go(HoverAudio *a) {
    if (atomic_fetch_sub(&a->held, 1) != 1) return;
    if (a->ring) {
        atomic_fetch_sub_explicit(&H.buffer_bytes, (uint64_t)HOVER_AUDIO_RING_FRAMES * 2uLL * sizeof(float), memory_order_relaxed);
        free(a->ring);
    }
    free(a);
}

static bool audio_is_gone(const void *who, uint64_t job) {
    (void)job;
    return atomic_load_explicit(&((const HoverAudio *)who)->stop, memory_order_acquire);
}

static void audio_rest(long ns) { nanosleep(&(struct timespec){ .tv_nsec = ns }, NULL); }

static bool audio_ring_push(void *to, float *stereo, int64_t frames) {
    HoverAudio *a = to;
    while (frames > 0) {
        if (atomic_load_explicit(&a->stop, memory_order_acquire)) return false;
        uint64_t w = atomic_load_explicit(&a->write_pos, memory_order_relaxed);
        uint64_t r = atomic_load_explicit(&a->read_pos, memory_order_acquire);
        uint64_t used = w - r;
        uint64_t free_space = used < HOVER_AUDIO_RING_FRAMES ? HOVER_AUDIO_RING_FRAMES - used : 0;
        if (free_space == 0) {
            audio_rest(5000000L);
            continue;
        }
        uint64_t take = (uint64_t)frames < free_space ? (uint64_t)frames : free_space;
        for (uint64_t i = 0; i < take; i++) {
            uint64_t idx = (w + i) % HOVER_AUDIO_RING_FRAMES;
            float l = stereo[i * 2], rv = stereo[i * 2 + 1];
            a->ring[idx * 2] = isfinite(l) ? (l > 1.0f ? 1.0f : l < -1.0f ? -1.0f : l) : 0.0f;
            a->ring[idx * 2 + 1] = isfinite(rv) ? (rv > 1.0f ? 1.0f : rv < -1.0f ? -1.0f : rv) : 0.0f;
        }
        atomic_store_explicit(&a->write_pos, w + take, memory_order_release);
        stereo += take * 2;
        frames -= (int64_t)take;
    }
    return true;
}

static void hover_pw_process(void *arg) {
    HoverAudio *a = arg;
    struct pw_buffer *b = pw_stream_dequeue_buffer(a->stream);
    if (!b) return;
    struct spa_data *d = &b->buffer->datas[0];
    float *out = d->data;
    if (!out) { pw_stream_queue_buffer(a->stream, b); return; }
    uint32_t n = d->maxsize / (2 * sizeof(float));
    if (b->requested && b->requested < n) n = (uint32_t)b->requested;
    bool stop = atomic_load_explicit(&a->stop, memory_order_acquire);
    uint64_t r = atomic_load_explicit(&a->read_pos, memory_order_relaxed);
    uint64_t w = atomic_load_explicit(&a->write_pos, memory_order_acquire);
    uint32_t consumed = 0;
    for (uint32_t i = 0; i < n; i++) {
        if (stop && a->gain > 0) a->gain--;
        bool avail = r < w && a->gain > 0;
        float g = avail ? a->volume * (float)a->gain / (float)HOVER_AUDIO_FADE : 0.0f;
        if (avail) {
            uint64_t idx = r % HOVER_AUDIO_RING_FRAMES;
            out[i * 2] = a->ring[idx * 2] * g;
            out[i * 2 + 1] = a->ring[idx * 2 + 1] * g;
            r++;
            consumed++;
        } else {
            out[i * 2] = 0.0f;
            out[i * 2 + 1] = 0.0f;
        }
    }
    atomic_store_explicit(&a->read_pos, r, memory_order_release);
    if (consumed > 0) atomic_fetch_add_explicit(&a->played_frames, consumed, memory_order_relaxed);
    if (a->gain == 0) atomic_store_explicit(&a->faded, true, memory_order_release);
    d->chunk->offset = 0;
    d->chunk->stride = 2 * sizeof(float);
    d->chunk->size = n * 2 * sizeof(float);
    b->size = n;
    pw_stream_queue_buffer(a->stream, b);
}

static const struct pw_stream_events HOVER_PW_EVENTS = {
    PW_VERSION_STREAM_EVENTS,
    .process = hover_pw_process,
};

static void update_audio_progress(HoverAudio *a) {
    if (a->duration_samples <= 0) return;
    uint64_t played = atomic_load_explicit(&a->played_frames, memory_order_relaxed);
    int64_t pos = (a->start_sample + (int64_t)played) % a->duration_samples;
    if (pos < 0) pos = 0;
    uint64_t bp = (uint64_t)((__int128)pos * 10000 / a->duration_samples);
    pthread_mutex_lock(&H.mu);
    if (atomic_load_explicit(&H.job, memory_order_acquire) == a->owner_job && H.kind == HOVER_KIND_AUDIO) {
        H.progress_bp = bp;
    }
    pthread_mutex_unlock(&H.mu);
}

static void *hover_audio_main(void *arg) {
    HoverAudio *a = arg;
    atomic_fetch_add_explicit(&H.active_audio, 1, memory_order_relaxed);

    Decoding d = {
        .src = { .gone = audio_is_gone, .who = a },
        .from = a->start_sample > 0 ? a->start_sample : 0,
        .until = INT64_MAX / 4,
        .sink = audio_ring_push,
        .to = a,
    };
    struct pw_thread_loop *pw_loop = NULL;
    bool pw_ok = false;

    if (decoding_open(&d, a->path)) {
        if (a->duration_samples <= 0) {
            int64_t dur_ticks = format_duration_ticks(&d.src);
            if (dur_ticks > 0) a->duration_samples = dur_ticks / SAMPLE_TICKS;
        }
        if (a->heard) {
            pw_init(NULL, NULL);
            pw_loop = pw_thread_loop_new("zonda-hover-audio", NULL);
            if (pw_loop) {
                a->gain = HOVER_AUDIO_FADE;
                pw_thread_loop_lock(pw_loop);
                pw_ok = pw_thread_loop_start(pw_loop) == 0;
                if (pw_ok) {
                    struct pw_properties *p = pw_properties_new(
                        PW_KEY_MEDIA_TYPE, "Audio",
                        PW_KEY_MEDIA_CATEGORY, "Playback",
                        PW_KEY_MEDIA_ROLE, "Music",
                        PW_KEY_NODE_NAME, "zonda-hover-audio", NULL);
                    a->stream = pw_stream_new_simple(pw_thread_loop_get_loop(pw_loop), "zonda-hover-audio", p, &HOVER_PW_EVENTS, a);
                    uint8_t mem[1024];
                    struct spa_pod_builder pb = SPA_POD_BUILDER_INIT(mem, sizeof(mem));
                    const struct spa_pod *params[1] = { spa_format_audio_raw_build(&pb, SPA_PARAM_EnumFormat,
                        &SPA_AUDIO_INFO_RAW_INIT(.format = SPA_AUDIO_FORMAT_F32, .rate = SOUND_RATE, .channels = 2,
                                                 .position = { SPA_AUDIO_CHANNEL_FL, SPA_AUDIO_CHANNEL_FR })) };
                    pw_ok = a->stream && pw_stream_connect(a->stream, PW_DIRECTION_OUTPUT, PW_ID_ANY,
                        PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_MAP_BUFFERS | PW_STREAM_FLAG_RT_PROCESS, params, 1) == 0;
                }
                pw_thread_loop_unlock(pw_loop);
            }
        }

        AVFrame *f = av_frame_alloc();
        uint64_t silent_start_ns = mono_ns();
        while (f && !atomic_load_explicit(&a->stop, memory_order_acquire)) {
            Decoded r = decoding_step(&d, f);
            av_frame_unref(f);
            if (!a->heard) {
                // Silent clock mode (headless/tests): drain ring at real-time 48 kHz rate.
                uint64_t elapsed_ns = mono_ns() - silent_start_ns;
                uint64_t target_read = (uint64_t)((__int128)elapsed_ns * SOUND_RATE / 1000000000uLL);
                uint64_t w = atomic_load_explicit(&a->write_pos, memory_order_acquire);
                uint64_t cur_r = atomic_load_explicit(&a->read_pos, memory_order_relaxed);
                uint64_t next_r = target_read < w ? target_read : w;
                if (next_r > cur_r) {
                    atomic_store_explicit(&a->read_pos, next_r, memory_order_release);
                    atomic_store_explicit(&a->played_frames, next_r, memory_order_relaxed);
                }
                if (w - next_r >= HOVER_AUDIO_RING_FRAMES / 2) audio_rest(HOVER_AUDIO_STEP_NS);
            }
            update_audio_progress(a);
            if (r == MISSED) {
                if (!decoding_restart(&d, a->path)) break;
                d.from = 0;
                continue;
            }
            if (r == BROKEN) break;
            if (r == ENDED) {
                decoding_flush(&d);
                if (!a->loop || atomic_load_explicit(&a->stop, memory_order_acquire)) break;
                if (!decoding_restart(&d, a->path)) break;
                d.from = 0;
            }
        }
        av_frame_free(&f);

        if (pw_loop) {
            if (pw_ok && atomic_load_explicit(&a->stop, memory_order_acquire)) {
                for (int tries = 0; tries < 8 && !atomic_load_explicit(&a->faded, memory_order_acquire); tries++) {
                    audio_rest(HOVER_AUDIO_STEP_NS);
                }
            }
            pw_thread_loop_lock(pw_loop);
            if (a->stream) {
                pw_stream_destroy(a->stream);
                a->stream = NULL;
            }
            pw_thread_loop_unlock(pw_loop);
            pw_thread_loop_stop(pw_loop);
            pw_thread_loop_destroy(pw_loop);
        }
    }

    decoding_close(&d);
    atomic_fetch_sub_explicit(&H.active_audio, 1, memory_order_relaxed);
    audio_let_go(a);
    return NULL;
}

static void hover_audio_stop_ui(void) {
    if (!H.audio) return;
    atomic_store_explicit(&H.audio->stop, true, memory_order_release);
    audio_let_go(H.audio);
    H.audio = NULL;
}

static void hover_audio_start_ui(uint64_t job, const char *path, int64_t start_ticks, int64_t duration_ticks, uint64_t thousandths, bool heard) {
    hover_audio_stop_ui();
    if (!path || !path[0]) return;
    HoverAudio *a = calloc(1, sizeof(*a));
    if (!a) return;
    size_t ring_bytes = (size_t)HOVER_AUDIO_RING_FRAMES * 2u * sizeof(float);
    a->ring = calloc(1, ring_bytes);
    if (!a->ring) { free(a); return; }
    atomic_fetch_add_explicit(&H.buffer_bytes, (uint64_t)ring_bytes, memory_order_relaxed);
    atomic_store(&a->held, 2);
    a->heard = heard;
    a->loop = true;
    a->volume = (float)(thousandths > 1000 ? 1000 : thousandths) / 1000.0f;
    a->start_sample = start_ticks > 0 ? start_ticks / SAMPLE_TICKS : 0;
    a->duration_samples = duration_ticks > 0 ? duration_ticks / SAMPLE_TICKS : 0;
    a->owner_job = job;
    snprintf(a->path, sizeof(a->path), "%s", path);
    pthread_t th;
    if (pthread_create(&th, NULL, hover_audio_main, a) != 0) {
        atomic_store(&a->held, 1);
        audio_let_go(a);
        return;
    }
    pthread_detach(th);
    H.audio = a;
}

// ---- Public FFI entry points (called from Blood on the UI thread)

void player_hover_start(
    const uint8_t *path, uint64_t path_len, uint64_t kind,
    uint64_t max_w, uint64_t max_h, uint64_t max_fps, uint64_t heard
) {
    pthread_once(&H_once, hover_sync_init);
    hover_audio_stop_ui();

    // Validate path (reject empty, overly long, or embedded NUL).
    bool valid_path = path && path_len > 0 && path_len < PATH_MAX;
    if (valid_path) {
        for (uint64_t i = 0; i < path_len; i++) {
            if (path[i] == 0) { valid_path = false; break; }
        }
    }

    uint32_t clamped_w = (uint32_t)(max_w < 16 ? 16 : max_w > HOVER_MAX_W ? HOVER_MAX_W : max_w);
    uint32_t clamped_h = (uint32_t)(max_h < 16 ? 16 : max_h > HOVER_MAX_H ? HOVER_MAX_H : max_h);
    uint32_t clamped_fps = (uint32_t)(max_fps < 1 ? 1 : max_fps > HOVER_MAX_FPS ? HOVER_MAX_FPS : max_fps);

    pthread_mutex_lock(&H.mu);
    trash_push_locked(&H.ready);
    trash_push_locked(&H.shown);
    H.ready_fresh = false;
    H.out_w = 0;
    H.out_h = 0;
    H.wave_ready = false;
    H.wave_len = 0;
    H.muted = true; // ALWAYS muted by default
    H.duration_ticks = 0;
    H.video_pts_ticks = 0;
    H.progress_bp = 0;
    atomic_store_explicit(&H.frames_emitted, 0, memory_order_relaxed);
    atomic_store_explicit(&H.frames_dropped_fps, 0, memory_order_relaxed);

    if (!valid_path || kind < HOVER_KIND_IMAGE || kind > HOVER_KIND_AUDIO) {
        H.path[0] = 0;
        H.kind = HOVER_KIND_NONE;
        H.state = HOVER_STATE_FAILED;
        H.has_audio = 0;
        atomic_fetch_add_explicit(&H.job, 1, memory_order_release);
        pthread_cond_signal(&H.cv);
        pthread_mutex_unlock(&H.mu);
        return;
    }

    memcpy(H.path, path, (size_t)path_len);
    H.path[path_len] = 0;
    H.kind = (uint32_t)kind;
    H.max_w = clamped_w;
    H.max_h = clamped_h;
    H.max_fps = clamped_fps;
    H.heard = heard != 0;
    H.state = HOVER_STATE_LOADING;
    H.has_audio = kind == HOVER_KIND_IMAGE ? 0 : kind == HOVER_KIND_AUDIO ? 1 : -1;
    atomic_fetch_add_explicit(&H.job, 1, memory_order_release);
    if (!H.worker_started) {
        H.quit = false;
        H.worker_started = pthread_create(&H.worker, NULL, hover_worker_main, NULL) == 0;
    }
    pthread_cond_signal(&H.cv);
    pthread_mutex_unlock(&H.mu);
}

void player_hover_stop(void) {
    pthread_once(&H_once, hover_sync_init);
    hover_audio_stop_ui();
    pthread_mutex_lock(&H.mu);
    atomic_fetch_add_explicit(&H.job, 1, memory_order_release);
    H.path[0] = 0;
    H.kind = HOVER_KIND_NONE;
    H.state = HOVER_STATE_IDLE;
    H.muted = true;
    H.has_audio = -1;
    H.out_w = 0;
    H.out_h = 0;
    H.ready_fresh = false;
    H.wave_ready = false;
    H.wave_len = 0;
    H.progress_bp = 0;
    trash_push_locked(&H.ready);
    trash_push_locked(&H.shown);
    pthread_cond_signal(&H.cv);
    pthread_mutex_unlock(&H.mu);
}

void player_hover_set_muted(uint64_t muted, uint64_t thousandths) {
    pthread_once(&H_once, hover_sync_init);
    if (muted != 0) {
        hover_audio_stop_ui();
        pthread_mutex_lock(&H.mu);
        H.muted = true;
        pthread_mutex_unlock(&H.mu);
        return;
    }
    char path[PATH_MAX] = "";
    int64_t start_ticks = 0, duration_ticks = 0;
    bool can_play = false, heard = false;
    uint64_t job = 0;
    pthread_mutex_lock(&H.mu);
    if (H.path[0] && (H.kind == HOVER_KIND_AUDIO || (H.kind == HOVER_KIND_VIDEO && H.has_audio != 0))) {
        memcpy(path, H.path, sizeof(path));
        start_ticks = H.kind == HOVER_KIND_VIDEO ? H.video_pts_ticks : 0;
        duration_ticks = H.duration_ticks;
        heard = H.heard;
        job = atomic_load_explicit(&H.job, memory_order_acquire);
        H.muted = false;
        can_play = true;
    }
    pthread_mutex_unlock(&H.mu);
    if (can_play) {
        hover_audio_start_ui(job, path, start_ticks, duration_ticks, thousandths, heard);
    }
}

uint64_t player_hover_poll(
    uint64_t *out_state, uint64_t *out_has_audio, uint64_t *out_w, uint64_t *out_h,
    uint64_t *out_seq, uint64_t *out_progress_bp
) {
    pthread_once(&H_once, hover_sync_init);
    pthread_mutex_lock(&H.mu);
    if (out_state) *out_state = H.state;
    if (out_has_audio) *out_has_audio = H.has_audio < 0 ? 2u : (uint64_t)H.has_audio;
    if (out_w) *out_w = H.out_w;
    if (out_h) *out_h = H.out_h;
    if (out_seq) *out_seq = H.next_seq;
    if (out_progress_bp) *out_progress_bp = H.progress_bp;
    uint64_t fresh = H.ready_fresh ? 1u : 0u;
    pthread_mutex_unlock(&H.mu);
    return fresh;
}

uint64_t player_hover_show(uint64_t host, uint64_t slot) {
    pthread_once(&H_once, hover_sync_init);
    pthread_mutex_lock(&H.mu);
    if (H.ready_fresh && H.ready.fmt != HOVER_FRAME_NONE) {
        trash_push_locked(&H.shown);
        H.shown = H.ready;
        H.ready = (HoverFrame){ 0 };
        H.ready_fresh = false;
        pthread_cond_signal(&H.cv);
    }
    pthread_mutex_unlock(&H.mu);

    if (H.shown.fmt == HOVER_FRAME_YUV420 && H.shown.yuv && valid_yuv420(H.shown.yuv)) {
        const AVFrame *f = H.shown.yuv;
        const uint8_t *const planes[3] = { f->data[0], f->data[1], f->data[2] };
        const uint32_t strides[3] = { (uint32_t)f->linesize[0], (uint32_t)f->linesize[1], (uint32_t)f->linesize[2] };
        return blood_linux_upload_external_yuv420(host, slot, planes, strides, (uint32_t)f->width, (uint32_t)f->height);
    }
    if (H.shown.fmt == HOVER_FRAME_RGBA && H.shown.rgba && H.shown.w > 0 && H.shown.h > 0) {
        uint64_t row_bytes = (uint64_t)H.shown.w * 4uLL;
        return blood_ui_upload_external_pixels(host, slot, H.shown.rgba, H.shown.bytes, H.shown.w, H.shown.h, row_bytes, 0u);
    }
    return 0u;
}

uint64_t player_hover_waveform(float *out_bars, uint64_t cap) {
    pthread_once(&H_once, hover_sync_init);
    pthread_mutex_lock(&H.mu);
    uint64_t n = 0;
    if (H.wave_ready && out_bars && cap > 0) {
        n = H.wave_len < cap ? H.wave_len : cap;
        memcpy(out_bars, H.wave, (size_t)n * sizeof(float));
    }
    pthread_mutex_unlock(&H.mu);
    return n;
}

void player_hover_stats(
    uint64_t *out_active_decoders, uint64_t *out_active_audio, uint64_t *out_buffer_bytes,
    uint64_t *out_frames_emitted, uint64_t *out_frames_dropped_fps
) {
    pthread_once(&H_once, hover_sync_init);
    if (out_active_decoders) *out_active_decoders = atomic_load_explicit(&H.active_decoders, memory_order_acquire);
    if (out_active_audio) *out_active_audio = atomic_load_explicit(&H.active_audio, memory_order_acquire);
    if (out_buffer_bytes) *out_buffer_bytes = atomic_load_explicit(&H.buffer_bytes, memory_order_acquire);
    if (out_frames_emitted) *out_frames_emitted = atomic_load_explicit(&H.frames_emitted, memory_order_acquire);
    if (out_frames_dropped_fps) *out_frames_dropped_fps = atomic_load_explicit(&H.frames_dropped_fps, memory_order_acquire);
}

void player_hover_close(void) {
    pthread_once(&H_once, hover_sync_init);
    hover_audio_stop_ui();

    pthread_mutex_lock(&H.mu);
    bool joined = H.worker_started;
    H.quit = true;
    H.path[0] = 0;
    H.kind = HOVER_KIND_NONE;
    H.state = HOVER_STATE_IDLE;
    H.muted = true;
    atomic_fetch_add_explicit(&H.job, 1, memory_order_release);
    trash_push_locked(&H.ready);
    trash_push_locked(&H.shown);
    pthread_cond_signal(&H.cv);
    pthread_mutex_unlock(&H.mu);

    if (joined) {
        pthread_join(H.worker, NULL);
        H.worker_started = false;
    }
    frame_free(&H.shown);
    frame_free(&H.ready);
    for (int i = 0; i < H.trashed; i++) frame_free(&H.trash[i]);
    H.trashed = 0;
    H.quit = false;

    // Wait briefly for detached audio thread fade-out & cleanup so tests observe 0 leaks.
    for (int i = 0; i < 60 && atomic_load_explicit(&H.active_audio, memory_order_acquire) > 0; i++) {
        audio_rest(5000000L);
    }
}
