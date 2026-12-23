// The FFmpeg side of the player. Each lane is a thread that decodes the pictures of one clip into a
// small queue; one more thread decodes sound, window after window, into the ring sound.c plays.
// Pictures are AVFrame references, so no plane is copied between the decoder and the GPU upload.
//
// The seeks, the first sample's place and the resampler calls repeat crates/zonda-media (decode.rs,
// audio.rs) step by step. At other sample rates than 48 kHz they decide the samples' exact values.
#define _GNU_SOURCE
#include "media.h"

#include <limits.h>
#include <math.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdio.h>
#include <string.h>

#include <libavcodec/avcodec.h>
#include <libavformat/avformat.h>
#include <libswresample/swresample.h>
#include <libswscale/swscale.h>

uint64_t blood_linux_upload_external_yuv420(
    uint64_t host, uint64_t slot, const uint8_t *const planes[3], const uint32_t strides[3], uint32_t w, uint32_t h);

#define TICKS 705600000LL // per second
#define SAMPLE_TICKS (TICKS / SOUND_RATE)
#define LANES 3
#define QUEUE 6
#define WINDOWS 16
#define MAX_DIM 8192
#define MAX_INVALID 64

typedef struct Lane Lane;
static bool cancelled(const Lane *l, uint64_t job);

static pthread_once_t quiet_log_once = PTHREAD_ONCE_INIT;
static void quiet_av_log(void) { av_log_set_level(AV_LOG_QUIET); }

// ---- Files

typedef struct {
    AVFormatContext *fmt;
    AVCodecContext *dec;
    AVPacket *packet;
    int stream;
    AVRational tb;
    int64_t start;      // the stream's first time stamp, in ticks
    bool drained;       // the end of the file was sent to the decoder
} Source;

// Rounds to the nearest tick, a half away from zero. False: it does not fit.
static bool to_ticks(int64_t pts, AVRational tb, int64_t *out) {
    if (tb.num <= 0 || tb.den <= 0) return false;
    __int128 n = (__int128)pts * tb.num * TICKS, half = tb.den / 2;
    n = (n < 0 ? n - half : n + half) / tb.den;
    *out = (int64_t)n;
    return n >= INT64_MIN && n <= INT64_MAX;
}

static void source_close(Source *s) {
    av_packet_free(&s->packet);
    avcodec_free_context(&s->dec);
    avformat_close_input(&s->fmt);
}

// The stream to use, or -1. Cover art is a video stream to FFmpeg, but never to Zonda.
static int pick_stream(AVFormatContext *fmt, enum AVMediaType type) {
    int best = av_find_best_stream(fmt, type, -1, -1, NULL, 0);
    if (type != AVMEDIA_TYPE_VIDEO || best < 0 || !(fmt->streams[best]->disposition & AV_DISPOSITION_ATTACHED_PIC))
        return best < 0 ? -1 : best;
    for (int i = 0; i < (int)fmt->nb_streams; i++)
        if (fmt->streams[i]->codecpar->codec_type == type && !(fmt->streams[i]->disposition & AV_DISPOSITION_ATTACHED_PIC)) return i;
    return -1;
}

static bool find_start(Source *s, enum AVMediaType type) {
    int64_t own = s->fmt->streams[s->stream]->start_time, file = s->fmt->start_time;
    int64_t least = type == AVMEDIA_TYPE_AUDIO ? 1 : INT64_MIN + 1; // Rust ignores sound that starts early
    s->start = 0;
    if (own >= least && s->tb.num > 0 && s->tb.den > 0) return to_ticks(own, s->tb, &s->start);
    return file < least || to_ticks(file, AV_TIME_BASE_Q, &s->start);
}

// False: there is nothing to play, and `*s` is empty.
static bool source_open(Source *s, const char *path, enum AVMediaType type) {
    *s = (Source){ .packet = av_packet_alloc() };
    pthread_once(&quiet_log_once, quiet_av_log); // like Rust; what matters is printed below
    int r = avformat_open_input(&s->fmt, path, NULL, NULL);
    if (r >= 0) r = avformat_find_stream_info(s->fmt, NULL);
    if (r >= 0 && (s->stream = pick_stream(s->fmt, type)) >= 0) {
        const AVStream *st = s->fmt->streams[s->stream];
        const AVCodec *codec = avcodec_find_decoder(st->codecpar->codec_id);
        s->tb = st->time_base;
        s->dec = avcodec_alloc_context3(codec);
        r = s->dec ? avcodec_parameters_to_context(s->dec, st->codecpar) : AVERROR(ENOMEM);
        if (r >= 0 && type == AVMEDIA_TYPE_VIDEO) s->dec->thread_count = 0; // as many as fit the machine
        if (r >= 0) r = avcodec_open2(s->dec, codec, NULL);
        if (r >= 0 && type == AVMEDIA_TYPE_AUDIO && (s->dec->sample_rate <= 0 || s->dec->ch_layout.nb_channels <= 0)) r = AVERROR(EINVAL);
        if (r >= 0 && type == AVMEDIA_TYPE_VIDEO && (s->dec->width > MAX_DIM || s->dec->height > MAX_DIM)) r = AVERROR(EINVAL);
        if (r >= 0 && s->packet && find_start(s, type)) return true;
        if (r >= 0) r = AVERROR(ERANGE);
    }
    if (r < 0) fprintf(stderr, "player: %s: %s\n", path, av_err2str(r));
    source_close(s);
    return false;
}

// Goes to the last keyframe at or before `at`, in ticks from the stream's start.
static bool source_seek(Source *s, int64_t at) {
    __int128 num = ((__int128)s->start + at) * 1000000;
    __int128 us = num / TICKS - (num % TICKS < 0);
    if (us < INT64_MIN || us > INT64_MAX) return false;
    if (avformat_seek_file(s->fmt, -1, INT64_MIN, (int64_t)us, (int64_t)us, 0) < 0) return false;
    avcodec_flush_buffers(s->dec);
    s->drained = false;
    return true;
}

// Decodes the next frame of the stream. False: there are no more, or cancelled.
static bool source_next(Source *s, AVFrame *f, const Lane *l, uint64_t job) {
    int bad_read = 0, bad_send = 0;
    for (;;) {
        if (cancelled(l, job)) return false;
        int r = avcodec_receive_frame(s->dec, f);
        if (r >= 0) return true;
        if (r == AVERROR_EOF || s->drained) return false;
        r = av_read_frame(s->fmt, s->packet);
        if (r == AVERROR_INVALIDDATA) {
            if (++bad_read >= MAX_INVALID) return false;
            continue;
        }
        bad_read = 0;
        s->drained = r < 0;
        if (r < 0 || s->packet->stream_index == s->stream) {
            int sr = avcodec_send_packet(s->dec, r < 0 ? NULL : s->packet);
            if (sr == AVERROR_INVALIDDATA) {
                if (++bad_send >= MAX_INVALID) { av_packet_unref(s->packet); return false; }
            } else if (sr >= 0) {
                bad_send = 0;
            }
        }
        av_packet_unref(s->packet);
    }
}

// The frame's time in ticks from the stream's start. One without a time stamp follows the last by `step`.
static bool frame_time(const Source *s, const AVFrame *f, bool any, int64_t last, int64_t step, int64_t *out) {
    int64_t pts = f->best_effort_timestamp != AV_NOPTS_VALUE ? f->best_effort_timestamp : f->pts, at;
    if (pts != AV_NOPTS_VALUE && to_ticks(pts, s->tb, &at)) {
        __int128 rel = (__int128)at - s->start;
        if (rel < INT64_MIN || rel > INT64_MAX) return false;
        *out = (int64_t)rel;
        return true;
    }
    if (!any) { *out = 0; return true; }
    __int128 next = (__int128)last + step;
    if (next < INT64_MIN || next > INT64_MAX) return false;
    *out = (int64_t)next;
    return true;
}

// ---- Pictures

typedef struct { AVFrame *f; int64_t at; uint64_t hash; } Picture;

struct Lane {
    pthread_t thread;
    bool init, started;
    pthread_mutex_t mu;
    pthread_cond_t cv;
    // Under mu (job is atomic so source_next can check cancellation without locking):
    _Atomic uint64_t job;       // raised for each clip; a thread working for an older one gives up
    bool quit, done;
    char path[PATH_MAX];
    int64_t from, until;
    Picture q[QUEUE];
    int head, count;
    Picture trash[QUEUE + 1];   // for the thread to free: the last one takes megabytes with it, 1 to 7 ms
    int trashed;
    // The UI thread's own:
    Picture shown;
};

static Lane lanes[LANES];
static _Atomic bool hashing;

static void drop(Picture *p) { av_frame_free(&p->f); }

static void discard(Lane *l, Picture *p) {
    if (p->f && l->trashed < QUEUE + 1) { l->trash[l->trashed++] = *p; p->f = NULL; }
    drop(p);
}

static void empty(Lane *l) {
    while (l->count) { discard(l, &l->q[l->head]); l->head = (l->head + 1) % QUEUE; l->count--; }
}

static bool valid_dims(const AVFrame *f) {
    return f->width > 0 && f->height > 0 && f->width <= MAX_DIM && f->height <= MAX_DIM;
}

static bool valid_yuv420_planes(const AVFrame *f) {
    int cw = (f->width + 1) / 2;
    return f->data[0] && f->data[1] && f->data[2] &&
        f->linesize[0] >= f->width && f->linesize[1] >= cw && f->linesize[2] >= cw;
}

// The same sum as `hash` in harness/media: rows in 8-byte words, zero-padded.
static uint64_t picture_hash(const AVFrame *f) {
    uint64_t sum = 0xcbf29ce484222325uLL;
    for (int p = 0; p < 3; p++) {
        int w = p ? (f->width + 1) / 2 : f->width, h = p ? (f->height + 1) / 2 : f->height;
        for (int y = 0; y < h; y++) for (int x = 0; x < w; x += 8) {
            uint64_t word = 0;
            memcpy(&word, f->data[p] + (ptrdiff_t)y * f->linesize[p] + x, (size_t)(w - x < 8 ? w - x : 8));
            sum = (sum ^ word) * 0x100000001b3uLL;
            sum = sum << 29 | sum >> 35;
        }
    }
    return sum;
}

// Everything the shader does not take as is (other pixel formats, matrices or ranges) becomes
// 4:2:0 BT.709 limited range here. Takes ownership of `in`.
static AVFrame *to_yuv420(struct SwsContext **sws, AVFrame *in) {
    if (!valid_dims(in)) { av_frame_free(&in); return NULL; }
    bool m709 = in->colorspace == AVCOL_SPC_BT709 || (in->colorspace == AVCOL_SPC_UNSPECIFIED && in->height >= 720);
    if (in->format == AV_PIX_FMT_YUV420P && m709 && in->color_range != AVCOL_RANGE_JPEG && valid_yuv420_planes(in)) return in;
    AVFrame *out = av_frame_alloc();
    if (out) {
        out->format = AV_PIX_FMT_YUV420P; out->width = in->width; out->height = in->height;
        out->colorspace = AVCOL_SPC_BT709; out->color_range = AVCOL_RANGE_MPEG;
        out->color_primaries = in->color_primaries; out->color_trc = in->color_trc;
        if (!*sws) *sws = sws_alloc_context();
        if (!*sws || av_frame_get_buffer(out, 0) < 0 || sws_scale_frame(*sws, out, in) < 0 || !valid_yuv420_planes(out)) av_frame_free(&out);
    }
    av_frame_free(&in);
    return out;
}

// Waits for room in the queue. False: the lane has other work now. Takes ownership of the picture.
static bool offer(Lane *l, uint64_t job, struct SwsContext **sws, Picture p) {
    if (!valid_dims(p.f)) { drop(&p); return true; }
    if (atomic_load_explicit(&hashing, memory_order_acquire)) {
        bool ok420 = (p.f->format == AV_PIX_FMT_YUV420P || p.f->format == AV_PIX_FMT_YUVJ420P) && valid_yuv420_planes(p.f);
        p.hash = ok420 ? picture_hash(p.f) : 0;
    }
    p.f = to_yuv420(sws, p.f);
    if (!p.f) return true;
    pthread_mutex_lock(&l->mu);
    while (l->count == QUEUE && atomic_load_explicit(&l->job, memory_order_relaxed) == job) pthread_cond_wait(&l->cv, &l->mu);
    bool ok = atomic_load_explicit(&l->job, memory_order_relaxed) == job;
    if (ok) l->q[(l->head + l->count++) % QUEUE] = p;
    pthread_mutex_unlock(&l->mu);
    if (!ok) drop(&p);
    return ok;
}

static bool current(const Lane *l, uint64_t job) {
    return atomic_load_explicit(&l->job, memory_order_acquire) == job;
}

// Queues the picture due at `from` and all after it that start before `until`. Those before `from`
// go no further: the picture that follows them is due already.
static void decode_clip(Lane *l, uint64_t job, const char *path, int64_t from, int64_t until, struct SwsContext **sws) {
    Source s;
    if (!source_open(&s, path, AVMEDIA_TYPE_VIDEO)) return;
    AVRational rate = s.fmt->streams[s.stream]->avg_frame_rate;
    int64_t step = rate.num > 0 && rate.den > 0 ? av_rescale(TICKS, rate.den, rate.num) : TICKS / 30;
    if (step <= 0) step = TICKS / 30;
    bool seeked = from > 0 && source_seek(&s, from), any = false;
    Picture due = { 0 }; // the best one so far for `from`
    int64_t last = 0;
    bool ok = true;
    while (ok && current(l, job)) {
        AVFrame *f = av_frame_alloc();
        if (!f || !source_next(&s, f, l, job)) { av_frame_free(&f); break; }
        int64_t at = 0;
        if (!frame_time(&s, f, any, last, step, &at)) { av_frame_free(&f); break; }
        Picture p = { .f = f, .at = at };
        if (seeked && !any && p.at > from) { // the keyframe came too late
            drop(&p);
            source_close(&s);
            if (!source_open(&s, path, AVMEDIA_TYPE_VIDEO)) return;
            seeked = false;
            continue;
        }
        last = p.at;
        if (!any || (due.f && p.at <= from)) { drop(&due); due = p; any = true; continue; }
        if (due.f) { ok = offer(l, job, sws, due); due.f = NULL; }
        if (ok && p.at < until) ok = offer(l, job, sws, p);
        else { drop(&p); break; }
    }
    if (due.f && ok) offer(l, job, sws, due); else drop(&due);
    source_close(&s);
}

static void *lane_main(void *arg) {
    Lane *l = arg;
    struct SwsContext *sws = NULL;
    uint64_t job = 0;
    pthread_mutex_lock(&l->mu);
    while (!l->quit) {
        uint64_t cur = atomic_load_explicit(&l->job, memory_order_relaxed);
        if (cur == job) { pthread_cond_wait(&l->cv, &l->mu); continue; }
        job = cur;
        char path[PATH_MAX];
        memcpy(path, l->path, sizeof(path));
        int64_t from = l->from, until = l->until;
        Picture trash[QUEUE + 1];
        int trashed = l->trashed;
        memcpy(trash, l->trash, sizeof(trash));
        l->trashed = 0;
        pthread_mutex_unlock(&l->mu);
        for (int i = 0; i < trashed; i++) drop(&trash[i]);
        if (path[0]) decode_clip(l, job, path, from, until, &sws);
        pthread_mutex_lock(&l->mu);
        if (atomic_load_explicit(&l->job, memory_order_relaxed) == job) l->done = true;
    }
    pthread_mutex_unlock(&l->mu);
    sws_free_context(&sws);
    return NULL;
}

uint64_t player_lanes(void) { return LANES; }

// Starts lane `i` on a clip: its pictures for the source times `from` to `until`. Whatever the lane
// held is dropped, and the file opens in the background. An empty path only drops it.
void player_lane_start(uint64_t i, const uint8_t *path, uint64_t len, int64_t from, int64_t until) {
    if (i >= LANES) return;
    Lane *l = &lanes[i];
    if (!l->started && (!path || len == 0)) return; // it holds nothing
    if (!l->init) {
        pthread_mutex_init(&l->mu, NULL);
        pthread_cond_init(&l->cv, NULL);
        l->init = true;
    }
    if (!l->started) {
        l->started = pthread_create(&l->thread, NULL, lane_main, l) == 0;
    }
    pthread_mutex_lock(&l->mu);
    discard(l, &l->shown);
    empty(l);
    atomic_store_explicit(&l->job, atomic_load_explicit(&l->job, memory_order_relaxed) + 1, memory_order_release);
    bool bad = !l->started || !path || len == 0 || len >= sizeof(l->path);
    l->done = bad;
    if (bad) {
        l->path[0] = 0;
    } else {
        memcpy(l->path, path, len);
        l->path[len] = 0;
    }
    l->from = from;
    l->until = until;
    pthread_cond_signal(&l->cv);
    pthread_mutex_unlock(&l->mu);
}

// The lane's next picture: 0 not decoded yet, 1 ready and it starts at `*at`, 2 there are no more.
uint64_t player_lane_next(uint64_t i, int64_t *at) {
    if (i >= LANES) return 2;
    Lane *l = &lanes[i];
    if (!l->init) return 2;
    pthread_mutex_lock(&l->mu);
    uint64_t state = l->count ? 1 : l->done ? 2 : 0;
    if (l->count && at) *at = l->q[l->head].at;
    pthread_mutex_unlock(&l->mu);
    return state;
}

// Makes the next picture, which must be ready, the one that `player_lane_show` shows.
void player_lane_take(uint64_t i) {
    if (i >= LANES) return;
    Lane *l = &lanes[i];
    if (!l->init) return;
    drop(&l->shown);
    pthread_mutex_lock(&l->mu);
    if (l->count > 0) {
        l->shown = l->q[l->head];
        l->head = (l->head + 1) % QUEUE;
        l->count--;
        pthread_cond_signal(&l->cv);
    }
    pthread_mutex_unlock(&l->mu);
}

// Size and, after player_hash_pictures(), contents of the picture taken last.
void player_lane_facts(uint64_t i, uint64_t *width, uint64_t *height, uint64_t *hash) {
    if (i >= LANES) {
        if (width) *width = 0;
        if (height) *height = 0;
        if (hash) *hash = 0;
        return;
    }
    const Picture *p = &lanes[i].shown;
    if (width) *width = p->f ? (uint64_t)p->f->width : 0;
    if (height) *height = p->f ? (uint64_t)p->f->height : 0;
    if (hash) *hash = p->hash;
}

void player_hash_pictures(void) { atomic_store_explicit(&hashing, true, memory_order_release); }

static uint64_t upload(uint64_t host, uint64_t slot, const uint8_t *const planes[3], const uint32_t strides[3], uint32_t w, uint32_t h) {
    uint64_t t0 = mono_ns();
    if (!blood_linux_upload_external_yuv420(host, slot, planes, strides, w, h)) return 0;
    uint64_t took = mono_ns() - t0;
    return took ? took : 1;
}

// Uploads the picture taken last. Returns the time that took in ns, 0 when the window refused it.
uint64_t player_lane_show(uint64_t i, uint64_t host, uint64_t slot) {
    if (i >= LANES) return 0;
    const AVFrame *f = lanes[i].shown.f;
    if (!f || !valid_dims(f) || !valid_yuv420_planes(f)) return 0;
    const uint8_t *const planes[3] = { f->data[0], f->data[1], f->data[2] };
    const uint32_t strides[3] = { (uint32_t)f->linesize[0], (uint32_t)f->linesize[1], (uint32_t)f->linesize[2] };
    return upload(host, slot, planes, strides, (uint32_t)f->width, (uint32_t)f->height);
}

uint64_t player_show_black(uint64_t host, uint64_t slot) {
    static const uint8_t y[4] = { 16, 16, 16, 16 }, c[1] = { 128 };
    return upload(host, slot, (const uint8_t *const[3]){ y, c, c }, (const uint32_t[3]){ 2, 1, 1 }, 2, 2);
}

// ---- Sound

typedef struct { char path[PATH_MAX]; int64_t from, count; } Window; // no path: silence

static struct {
    pthread_t thread;
    bool started;
    pthread_mutex_t mu;
    pthread_cond_t cv;
    _Atomic bool quit;
    _Atomic uint64_t cue; // raised when what is queued and decoded stops being wanted
    uint64_t writing;     // the thread's own: the cue it decodes for
    Window q[WINDOWS];
    int head, count;
} W = { .mu = PTHREAD_MUTEX_INITIALIZER, .cv = PTHREAD_COND_INITIALIZER };

// For the sound thread: whether the player closes or went elsewhere.
static bool stale(void) { return atomic_load(&W.quit) || atomic_load(&W.cue) != W.writing; }

// Whether lane `l` has other work now. Without a lane: whether the sound thread has.
static bool cancelled(const Lane *l, uint64_t job) { return l ? !current(l, job) : stale(); }

// Writes to the ring as it drains. NULL: silence. False: it is not wanted any more.
static bool feed(const float *stereo, int64_t frames) {
    while (frames > 0) {
        if (stale()) return false;
        uint32_t n = ring_space();
        if (n > frames) n = (uint32_t)frames;
        if (n == 0) { nanosleep(&(struct timespec){ 0, 5000000 }, NULL); continue; }
        ring_write(stereo, n);
        if (stereo) stereo += (size_t)n * 2;
        frames -= n;
    }
    return true;
}

// The mixer's limiter: straight up to 0.95, then bent so that it never passes 1.
static float limit(float in) {
    double s = isfinite(in) ? fmin(fmax(in, -1.0), 1.0) : 0.0, size = fabs(s);
    return size <= 0.95 ? (float)s : (float)copysign(0.95 + 0.05 * tanh((size - 0.95) / 0.05), s);
}

typedef struct {
    Source src;
    struct SwrContext *swr;
    int format, rate;           // what swr was made for, with `layout`
    AVChannelLayout layout;
    float *buf;
    unsigned cap;
    int64_t from, until;        // the window, in samples of the source
    int64_t at;                 // the sample that comes out next. Counted, not read from time stamps: Rust does the same
} Decoding;

// Resamples `f` (NULL: what the resampler still holds) and feeds the part inside the window.
static bool resample(Decoding *d, const AVFrame *f) {
    for (;;) {
        int est = swr_get_out_samples(d->swr, f ? f->nb_samples : 0);
        if (est < 0 || est > INT_MAX - 64) return false;
        int most = est + 64;
        av_fast_malloc(&d->buf, &d->cap, (size_t)most * 2 * sizeof(float));
        if (!d->buf) return false;
        int n = swr_convert(d->swr, (uint8_t *[]){ (uint8_t *)d->buf }, most, f ? (const uint8_t *const *)f->extended_data : NULL, f ? f->nb_samples : 0);
        if (n < 0) return false;
        if (n == 0) return true;
        int64_t first = d->at > d->from ? d->at : d->from, end = d->at + n < d->until ? d->at + n : d->until;
        int64_t at = d->at;
        d->at += n;
        if (first < end) {
            float *out = d->buf + (first - at) * 2;
            for (int64_t i = 0; i < (end - first) * 2; i++) out[i] = limit(out[i]);
            if (!feed(out, end - first)) return false;
        }
        if (f) return true;
    }
}

static bool fit_resampler(Decoding *d, AVFrame *f) {
    if (f->ch_layout.nb_channels <= 0) {
        if (av_channel_layout_copy(&f->ch_layout, &d->src.dec->ch_layout) < 0) return false;
    }
    if (f->ch_layout.order == AV_CHANNEL_ORDER_UNSPEC) av_channel_layout_default(&f->ch_layout, f->ch_layout.nb_channels);
    if (f->sample_rate <= 0) f->sample_rate = d->src.dec->sample_rate;
    if (d->swr && d->format == f->format && d->rate == f->sample_rate && !av_channel_layout_compare(&d->layout, &f->ch_layout)) return true;
    if (d->swr && !resample(d, NULL)) return false;
    d->format = f->format;
    d->rate = f->sample_rate;
    const AVChannelLayout stereo = AV_CHANNEL_LAYOUT_STEREO;
    if (av_channel_layout_copy(&d->layout, &f->ch_layout) < 0 ||
        swr_alloc_set_opts2(&d->swr, &stereo, AV_SAMPLE_FMT_FLT, SOUND_RATE, &f->ch_layout, f->format, f->sample_rate, 0, NULL) < 0 ||
        swr_init(d->swr) < 0) {
        swr_free(&d->swr);
        return false;
    }
    return true;
}

// Feeds the window's samples. False: nothing was fed, because the seek went past the window's start.
static bool decode_window(Decoding *d, bool seeked) {
    AVFrame *f = av_frame_alloc();
    bool any = false, missed = false, failed = false;
    while (f && d->at < d->until && !stale() && source_next(&d->src, f, NULL, 0)) {
        if (f->nb_samples == 0) continue;
        if (!any && seeked) {
            int64_t pts = f->best_effort_timestamp != AV_NOPTS_VALUE ? f->best_effort_timestamp : f->pts, t = 0;
            missed = pts == AV_NOPTS_VALUE || !to_ticks(pts, d->src.tb, &t);
            __int128 diff = (__int128)t - d->src.start;
            __int128 q = diff / SAMPLE_TICKS - (diff % SAMPLE_TICKS < 0);
            if (missed || q < INT64_MIN || q > INT64_MAX || (int64_t)q > d->from) { missed = true; break; }
            d->at = (int64_t)q;
        }
        any = true;
        if (!fit_resampler(d, f) || !resample(d, f)) { failed = true; break; }
    }
    if (any && !missed && !failed && !stale() && d->at < d->until && d->swr) resample(d, NULL);
    av_frame_free(&f);
    return !missed && (any || !seeked);
}

static void play_window(const Window *w) {
    if (w->count <= 0) return;
    Decoding d = { .from = w->from, .until = w->from + w->count };
    if (!stale() && w->path[0] && source_open(&d.src, w->path, AVMEDIA_TYPE_AUDIO)) {
        int64_t target = w->from * SAMPLE_TICKS - TICKS / 10; // a decoder needs some sound before the cut
        bool seeked = target > 0 && source_seek(&d.src, target);
        if (!decode_window(&d, seeked) && !stale()) {
            d.at = 0;
            swr_free(&d.swr);
            if (source_seek(&d.src, 0)) decode_window(&d, false);
            else {
                source_close(&d.src);
                if (!stale() && source_open(&d.src, w->path, AVMEDIA_TYPE_AUDIO)) decode_window(&d, false);
            }
        }
        source_close(&d.src);
    }
    int64_t fed = d.at < d.from ? 0 : d.at < d.until ? d.at - d.from : w->count;
    feed(NULL, w->count - fed); // no sound stream, or sound that ends before the picture
    swr_free(&d.swr);
    av_channel_layout_uninit(&d.layout);
    av_free(d.buf);
}

static void *sound_main(void *arg) {
    (void)arg;
    static Window w;
    for (;;) {
        pthread_mutex_lock(&W.mu);
        while (!W.count && !atomic_load(&W.quit)) pthread_cond_wait(&W.cv, &W.mu);
        bool quit = atomic_load(&W.quit);
        if (!quit && W.count) { w = W.q[W.head]; W.head = (W.head + 1) % WINDOWS; W.count--; }
        uint64_t cue = atomic_load(&W.cue);
        pthread_mutex_unlock(&W.mu);
        if (quit) return NULL;
        if (cue != W.writing) { W.writing = cue; ring_cue(cue); }
        play_window(&w);
    }
}

// Stops the sound and forgets the windows. Those added next belong to `cue`.
void player_sound_cue(uint64_t cue) {
    ring_stop();
    pthread_mutex_lock(&W.mu);
    W.count = 0;
    atomic_store(&W.cue, cue);
    pthread_mutex_unlock(&W.mu);
}

// Queues the next `count` samples of the timeline: those of the file at `path` from sample `from`
// on, or silence without a path. False: the queue is full.
uint64_t player_sound_add(const uint8_t *path, uint64_t len, int64_t from, int64_t count) {
    pthread_mutex_lock(&W.mu);
    if (!W.started) W.started = pthread_create(&W.thread, NULL, sound_main, NULL) == 0;
    if (!W.started) { pthread_mutex_unlock(&W.mu); return 0; }
    bool room = W.count < WINDOWS;
    if (room) {
        Window *w = &W.q[(W.head + W.count++) % WINDOWS];
        if (!path || len >= sizeof(w->path)) len = 0;
        if (len > 0) memcpy(w->path, path, len);
        w->path[len] = 0;
        w->from = from;
        w->count = count;
        pthread_cond_signal(&W.cv);
    }
    pthread_mutex_unlock(&W.mu);
    return room;
}

// Stops every thread. The player can be used again afterwards.
void player_decode_close(void) {
    pthread_mutex_lock(&W.mu);
    atomic_store(&W.quit, true);
    pthread_cond_signal(&W.cv);
    pthread_mutex_unlock(&W.mu);
    if (W.started) pthread_join(W.thread, NULL);
    W.started = false;
    atomic_store(&W.quit, false);
    W.head = W.count = 0;
    atomic_store(&W.cue, 0);
    W.writing = 0;
    for (int i = 0; i < LANES; i++) {
        Lane *l = &lanes[i];
        if (!l->started) continue;
        pthread_mutex_lock(&l->mu);
        l->quit = true;
        atomic_store_explicit(&l->job, atomic_load_explicit(&l->job, memory_order_relaxed) + 1, memory_order_release);
        pthread_cond_signal(&l->cv);
        pthread_mutex_unlock(&l->mu);
    }
    for (int i = 0; i < LANES; i++) {
        Lane *l = &lanes[i];
        if (l->started) pthread_join(l->thread, NULL);
        empty(l);
        drop(&l->shown);
        for (int j = 0; j < l->trashed; j++) drop(&l->trash[j]);
        if (l->init) {
            pthread_cond_destroy(&l->cv);
            pthread_mutex_destroy(&l->mu);
        }
        *l = (Lane){ 0 };
    }
}
