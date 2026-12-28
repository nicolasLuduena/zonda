// The pictures of the player, and the sound of `Player`. Each lane is a thread that decodes the
// pictures of one clip into a small queue; one more thread decodes sound, window after window, into
// the ring sound.c plays. Pictures are AVFrame references: the decoder's own planes wherever they can
// be shown as they are. A film's lane also packs the pictures that come next into buffers on the GPU, so
// that all the UI thread has to do for them is to ask for a copy.
#include "pack.h"
#include "source.h"

#include <limits.h>
#include <math.h>
#include <stdatomic.h>
#include <stdlib.h>
#include <string.h>

#include <libswscale/swscale.h>

uint64_t blood_ui_upload_external_yuv420(
    uint64_t host, uint64_t slot, const uint8_t *const planes[3], const uint32_t strides[3], uint32_t w, uint32_t h);

#define LANES 3       // that `Player` uses
#define MAX_LANES 32  // that `Film` may use: a lane has no thread until it is started
#define QUEUE 6
#define WINDOWS 16
#define FILM_THREADS_MIN 2 // per decoder: a film has several at work at once, which share the processors
#define FILM_THREADS_MAX 4
#define TRASH (2 * QUEUE + 2)

// ---- Pictures

// `pack`: the number of the use of a buffer that has it packed. 0: none has.
typedef struct { AVFrame *f; int64_t at; uint64_t hash, pack; } Picture;

typedef struct {
    zonda_thread_t thread;
    bool init, started;
    zonda_mutex_t mu;
    zonda_cond_t cv;
    // Under mu (job is atomic so source_next can check cancellation without locking):
    _Atomic uint64_t job;       // raised for each clip; a thread working for an older one gives up
    bool quit, done;
    char path[PATH_MAX];
    int64_t from, until;
    bool film;                  // for `Film`: pictures as they are displayed, in their own colours
    Picture q[QUEUE];
    int head, count;
    AVFrame *trash[TRASH];      // for the thread to free: the last one takes megabytes with it, 1 to 7 ms
    int trashed;
    bool starved;               // a picture was not packed: there was no buffer for it
    uint64_t held;              // or it was too early for it: the time to try again
    // The UI thread's own:
    Picture shown;
} Lane;

static Lane lanes[MAX_LANES];
static _Atomic bool hashing;
static _Atomic uint64_t film_decoders = 1; // that are at work at the same time

// ---- A lane's queue

static void drop(Picture *p) { av_frame_free(&p->f); }

// Leaves the picture to the thread to free.
static void discard(Lane *l, Picture *p) {
    pack_let_go(p->pack);
    if (p->f && l->trashed < TRASH) { l->trash[l->trashed++] = p->f; p->f = NULL; }
    drop(p);
    *p = (Picture){ 0 };
}

static void empty(Lane *l) {
    while (l->count) { discard(l, &l->q[l->head]); l->head = (l->head + 1) % QUEUE; l->count--; }
}

static bool valid_dims(const AVFrame *f) {
    return f->width > 0 && f->height > 0 && f->width <= MAX_DIM && f->height <= MAX_DIM;
}

static bool valid_coded_dims(const AVFrame *f) {
    return f && f->width > 0 && f->height > 0 &&
        f->width <= MAX_CODED_DIM && f->height <= MAX_CODED_DIM &&
        (uint64_t)f->width * (uint64_t)f->height <= MAX_CODED_PIXELS;
}

// Scales `(w, h)` proportionally to fit inside `MAX_DIM x MAX_DIM` (8,192 px per side) with
// even dimensions >= 2 (valid YUV420P) so panoramic / >8K video plays cleanly on GPUs with an
// 8,192 px 2D texture limit.
static void fit_within_max_dim(int w, int h, int *out_w, int *out_h) {
    if (w <= MAX_DIM && h <= MAX_DIM) { *out_w = w; *out_h = h; return; }
    uint64_t uw = (uint64_t)w, uh = (uint64_t)h;
    uint64_t nw, nh;
    if (uw >= uh) {
        nw = MAX_DIM;
        nh = (uh * MAX_DIM + uw / 2) / uw;
    } else {
        nh = MAX_DIM;
        nw = (uw * MAX_DIM + uh / 2) / uh;
    }
    if (nw < 2) nw = 2;
    if (nh < 2) nh = 2;
    if (nw & 1) nw--;
    if (nh & 1) nh--;
    if (nw < 2) nw = 2;
    if (nh < 2) nh = 2;
    *out_w = (int)nw;
    *out_h = (int)nh;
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

// Everything the shader does not take as is (other pixel formats, matrices, ranges, or frames
// wider/taller than 8,192 px) becomes 4:2:0 BT.709 limited range <= MAX_DIM here. Takes ownership of `in`.
static AVFrame *to_yuv420(struct SwsContext **sws, AVFrame *in) {
    if (!valid_coded_dims(in)) { av_frame_free(&in); return NULL; }
    int dst_w = in->width, dst_h = in->height;
    fit_within_max_dim(in->width, in->height, &dst_w, &dst_h);
    bool m709 = in->colorspace == AVCOL_SPC_BT709 || (in->colorspace == AVCOL_SPC_UNSPECIFIED && in->height >= 720);
    if (dst_w == in->width && dst_h == in->height && in->format == AV_PIX_FMT_YUV420P && m709 && in->color_range != AVCOL_RANGE_JPEG && valid_yuv420_planes(in)) return in;
    AVFrame *out = av_frame_alloc();
    if (out) {
        out->format = AV_PIX_FMT_YUV420P; out->width = dst_w; out->height = dst_h;
        out->colorspace = AVCOL_SPC_BT709; out->color_range = AVCOL_RANGE_MPEG;
        out->color_primaries = in->color_primaries; out->color_trc = in->color_trc;
        if (!*sws) *sws = sws_alloc_context();
        if (!*sws || av_frame_get_buffer(out, 0) < 0 || sws_scale_frame(*sws, out, in) < 0 || !valid_yuv420_planes(out)) av_frame_free(&out);
    }
    av_frame_free(&in);
    return out;
}

// ---- Pictures for a film, as apps/frames makes them

typedef struct {
    struct SwsContext *sws;
    bool film;
    // For a film's file: its size with square pixels, before it is turned, and what its pictures are
    // when they don't say.
    int square_w, square_h;
    Turned turned;
    enum AVColorSpace space;
    enum AVColorRange range;
} Converter;

static bool full_range_format(int fmt) {
    return fmt == AV_PIX_FMT_YUVJ411P || fmt == AV_PIX_FMT_YUVJ420P || fmt == AV_PIX_FMT_YUVJ422P ||
        fmt == AV_PIX_FMT_YUVJ440P || fmt == AV_PIX_FMT_YUVJ444P;
}

// The renderer knows two matrices, and any other counts as BT.709.
static enum AVColorSpace known_space(enum AVColorSpace s) {
    return s == AVCOL_SPC_BT470BG || s == AVCOL_SPC_SMPTE170M ? AVCOL_SPC_BT470BG : AVCOL_SPC_BT709;
}

static enum AVColorRange known_range(enum AVColorRange r, int fmt) {
    if (r == AVCOL_RANGE_JPEG || r == AVCOL_RANGE_MPEG) return r;
    return full_range_format(fmt) ? AVCOL_RANGE_JPEG : AVCOL_RANGE_MPEG;
}

// The largest whole number whose square is at most `n`.
static uint64_t root(unsigned __int128 n) {
    uint64_t lo = 0, hi = UINT32_MAX;
    while (lo < hi) {
        uint64_t mid = lo + (hi - lo + 1) / 2;
        if ((unsigned __int128)mid * mid <= n) lo = mid; else hi = mid - 1;
    }
    return lo;
}

// Reads what the file says about its pictures. The width is stretched to square pixels, but not to more
// than 8192 a side or 2^26 pixels: past that the height shrinks instead.
static void look_at(Converter *c, const Source *s) {
    AVStream *st = s->fmt->streams[s->stream];
    uint64_t w = (uint64_t)s->dec->width, h = (uint64_t)s->dec->height;
    AVRational sar = av_guess_sample_aspect_ratio(s->fmt, st, NULL);
    if (sar.num <= 0 || sar.den <= 0) sar = (AVRational){ 1, 1 };
    uint64_t wide = (w * (uint64_t)sar.num + (uint64_t)sar.den / 2) / (uint64_t)sar.den;
    if (wide < 1) wide = 1;
    uint64_t most_w = MAX_DIM < w * 4096 ? MAX_DIM : w * 4096, most = 1uLL << 26;
    if (w * h > most) most = w * h;
    c->square_w = (int)wide;
    c->square_h = (int)h;
    if (wide > most_w || wide * h > most) {
        uint64_t fit = root((unsigned __int128)most * wide / (h ? h : 1));
        fit = fit < 1 ? 1 : fit > most_w ? most_w : fit;
        uint64_t tall = (uint64_t)((unsigned __int128)fit * h / wide);
        c->square_w = (int)fit;
        c->square_h = tall < 1 ? 1 : (int)tall;
        if (c->square_w < 2) c->square_w = 2;
        if (c->square_h < 2) c->square_h = 2;
        if (c->square_w & 1) c->square_w--;
        if (c->square_h & 1) c->square_h--;
    }
    fit_within_max_dim(c->square_w, c->square_h, &c->square_w, &c->square_h);
    c->turned = turned_by(st);
    c->space = known_space(s->dec->colorspace);
    c->range = known_range(s->dec->color_range, s->dec->pix_fmt);
}

static AVFrame *picture_420(int w, int h) {
    AVFrame *f = av_frame_alloc();
    if (!f) return NULL;
    f->format = AV_PIX_FMT_YUV420P; f->width = w; f->height = h;
    if (av_frame_get_buffer(f, 32) < 0 || !valid_yuv420_planes(f)) av_frame_free(&f);
    return f;
}

// 4:2:0 at the size and the way up that a viewer sees. `colorspace` and `color_range` say how to read
// it: always one of the two that the renderer knows. Takes ownership of `in`.
static AVFrame *to_displayed(Converter *c, AVFrame *in) {
    if (!valid_coded_dims(in)) { av_frame_free(&in); return NULL; }
    enum AVColorSpace space = in->colorspace == AVCOL_SPC_UNSPECIFIED ? c->space : known_space(in->colorspace);
    enum AVColorRange range = in->color_range != AVCOL_RANGE_UNSPECIFIED ? known_range(in->color_range, in->format)
        : full_range_format(in->format) ? AVCOL_RANGE_JPEG : c->range;
    bool planar = (in->format == AV_PIX_FMT_YUV420P || in->format == AV_PIX_FMT_YUVJ420P) && valid_yuv420_planes(in);
    if (!planar || in->width != c->square_w || in->height != c->square_h) {
        AVFrame *out = picture_420(c->square_w, c->square_h);
        c->sws = sws_getCachedContext(c->sws, in->width, in->height, in->format, c->square_w, c->square_h,
            full_range_format(in->format) ? AV_PIX_FMT_YUVJ420P : AV_PIX_FMT_YUV420P, SWS_BILINEAR, NULL, NULL, NULL);
        if (!out || !c->sws || sws_scale(c->sws, (const uint8_t *const *)in->data, in->linesize, 0, in->height, out->data, out->linesize) <= 0) av_frame_free(&out);
        av_frame_free(&in);
        in = out;
    }
    Turned t = c->turned;
    if (in && (t.transpose || t.reverse_columns || t.reverse_rows)) {
        AVFrame *out = t.transpose ? picture_420(in->height, in->width) : picture_420(in->width, in->height);
        for (int p = 0; out && p < 3; p++)
            turn_plane(out->data[p], out->linesize[p], in->data[p], in->linesize[p], p ? (in->width + 1) / 2 : in->width, p ? (in->height + 1) / 2 : in->height, t);
        av_frame_free(&in);
        in = out;
    }
    if (in) { in->colorspace = space; in->color_range = range; }
    return in;
}

// Packs the first picture in the queue that isn't yet, among those that are shown next: two while the lane is
// on, one before. The lock is let go meanwhile. False: there was nothing to do, or no buffer for it.
static bool pack_next(Lane *l, Room *room) {
    if (!l->film) return false;
    int ahead = l->shown.f ? 2 : 1;
    for (int i = 0; i < ahead && i < l->count; i++) {
        Picture *p = &l->q[(l->head + i) % QUEUE];
        if (!valid_yuv420_planes(p->f)) continue;
        if (pack_holds(p->pack)) continue;
        PackJob job;
        PackAnswer answer = pack_begin(p->f, &job, &l->held);
        if (answer != PACK_GO) { l->starved |= answer == PACK_NONE; return false; }
        AVFrame *f = av_frame_clone(p->f); // the UI thread may take the picture meanwhile
        if (!f) { pack_end(&job, false); return false; }
        p->pack = job.use;
        zonda_mutex_unlock(&l->mu);
        bool ok = pack_write(&job, f, room);
        zonda_mutex_lock(&l->mu);
        // It may be gone from the queue by now. Only the number tells: a file can show one frame twice, and both
        // pictures have the same planes then.
        Picture *its = NULL;
        for (int n = 0; n < l->count && !its; n++) {
            Picture *q = &l->q[(l->head + n) % QUEUE];
            if (q->pack == job.use) its = q;
        }
        if (its && !ok) its->pack = 0;
        pack_end(&job, its && ok);
        if (l->trashed < TRASH) l->trash[l->trashed++] = f; else av_frame_free(&f);
        return ok;
    }
    return false;
}

// What the thread does while it holds the lock and has nothing to decode. It lets go of the lock for it.
// False: nothing is left to do.
static bool chores(Lane *l, Room *room) {
    if (l->trashed == 0) return pack_next(l, room);
    AVFrame *trash[TRASH];
    int n = l->trashed;
    memcpy(trash, l->trash, sizeof(trash));
    l->trashed = 0;
    zonda_mutex_unlock(&l->mu);
    for (int i = 0; i < n; i++) av_frame_free(&trash[i]);
    zonda_mutex_lock(&l->mu);
    return true;
}

// Waits for news, or until the time to pack has come.
static void idle(Lane *l) {
    uint64_t until = l->held;
    l->held = 0;
    if (until) zonda_cond_timedwait_until_ns(&l->cv, &l->mu, until); else zonda_cond_wait(&l->cv, &l->mu);
}

// Waits for room in the queue. False: the lane has other work now. Takes ownership of the picture.
static bool offer(Lane *l, uint64_t job, Converter *c, Room *room, Picture p) {
    if (!valid_coded_dims(p.f)) { drop(&p); return true; }
    if (atomic_load_explicit(&hashing, memory_order_acquire)) {
        bool ok420 = (p.f->format == AV_PIX_FMT_YUV420P || p.f->format == AV_PIX_FMT_YUVJ420P) && valid_yuv420_planes(p.f);
        p.hash = ok420 ? picture_hash(p.f) : 0;
    }
    p.f = c->film ? to_displayed(c, p.f) : to_yuv420(&c->sws, p.f);
    if (!p.f || !valid_dims(p.f)) { drop(&p); return true; }
    zonda_mutex_lock(&l->mu);
    while (atomic_load_explicit(&l->job, memory_order_relaxed) == job) {
        if (chores(l, room)) continue;
        if (l->count < QUEUE) break;
        idle(l);
    }
    bool ok = atomic_load_explicit(&l->job, memory_order_relaxed) == job;
    if (ok) l->q[(l->head + l->count++) % QUEUE] = p;
    zonda_mutex_unlock(&l->mu);
    if (!ok) drop(&p);
    return ok;
}


static bool lane_gone(const void *who, uint64_t job) {
    return atomic_load_explicit(&((const Lane *)who)->job, memory_order_acquire) != job;
}

static int film_threads(void) {
    uint64_t each = (uint64_t)zonda_cpu_count() / atomic_load_explicit(&film_decoders, memory_order_relaxed);
    return each < FILM_THREADS_MIN ? FILM_THREADS_MIN : each > FILM_THREADS_MAX ? FILM_THREADS_MAX : (int)each;
}

// Queues the picture due at `from` and all after it that start before `until`. Those before `from`
// go no further: the picture that follows them is due already. `s` may still have the file open from
// the last time, up to its picture at `*last`, and keeps it.
static void decode_clip(Lane *l, uint64_t job, const char *path, int64_t from, int64_t until, Converter *c, Room *room, Source *s, int64_t *last) {
    s->gone = lane_gone;
    s->who = l;
    s->job = job;
    int threads = c->film ? film_threads() : 0;
    bool opened = !s->fmt;
    if (opened) {
        if (!source_open(s, path, AVMEDIA_TYPE_VIDEO, threads)) return;
        look_at(c, s);
    }
    AVRational rate = s->fmt->streams[s->stream]->avg_frame_rate;
    int64_t step = rate.num > 0 && rate.den > 0 ? av_rescale(TICKS, rate.den, rate.num) : TICKS / 30;
    if (step <= 0) step = TICKS / 30;
    // Going on from where the last job ended beats a seek when the way is short.
    bool is_near = !opened && !s->drained && *last < from && from - *last < TICKS / 2;
    bool seeked = is_near || ((from > 0 || !opened) && source_seek(s, from)), any = false;
    if (!opened && !seeked) {
        source_close(s);
        if (!source_open(s, path, AVMEDIA_TYPE_VIDEO, threads)) return;
    }
    Picture due = { 0 }; // the best one so far for `from`
    bool ok = true;
    while (ok && !lane_gone(l, job)) {
        AVFrame *f = av_frame_alloc();
        if (!f || !source_next(s, f)) {
            av_frame_free(&f);
            // The file ends before `from`: its last picture is due, and was passed already.
            if (is_near && !any && !lane_gone(l, job) && source_seek(s, from)) { is_near = false; continue; }
            break;
        }
        int64_t at = 0;
        if (!frame_time(s, f, any || is_near, *last, step, &at)) { av_frame_free(&f); break; }
        Picture p = { .f = f, .at = at };
        if (seeked && !any && p.at > from && !(from == 0 && !is_near)) { // the keyframe came too late
            drop(&p);
            if (is_near && source_seek(s, from)) { is_near = false; continue; }
            source_close(s);
            if (!source_open(s, path, AVMEDIA_TYPE_VIDEO, threads)) return;
            seeked = is_near = false;
            continue;
        }
        *last = p.at;
        if (!any || (due.f && p.at <= from)) { drop(&due); due = p; any = true; continue; }
        if (due.f) { ok = offer(l, job, c, room, due); due.f = NULL; }
        if (ok && p.at < until) ok = offer(l, job, c, room, p);
        else { drop(&p); break; }
    }
    if (due.f && ok) offer(l, job, c, room, due); else drop(&due);
    if (!any && !lane_gone(l, job)) source_close(s); // another try opens it anew
}

static void *lane_main(void *arg) {
    // After a cut the decoders keep every processor busy, and the UI thread would wait for one in the middle of
    // a frame. FFmpeg's threads start here and are like this one.
    zonda_thread_yield_to_others();
    Lane *l = arg;
    Converter c = { 0 };
    Room room = { 0 };
    Source kept = { 0 };        // the last file of a film's lane, open for the next job
    char kept_path[PATH_MAX] = "";
    zonda_file_id kept_stat = { 0 };
    int64_t kept_last = 0;
    uint64_t job = 0;
    zonda_mutex_lock(&l->mu);
    while (!l->quit) {
        uint64_t cur = atomic_load_explicit(&l->job, memory_order_relaxed);
        if (cur == job) { if (!chores(l, &room)) idle(l); continue; }
        job = cur;
        char path[PATH_MAX];
        memcpy(path, l->path, sizeof(path));
        int64_t from = l->from, until = l->until;
        bool film = l->film;
        zonda_mutex_unlock(&l->mu);
        // Somebody may have put another file in its place.
        zonda_file_id now = { 0 };
        if (path[0] && zonda_stat_utf8(path, &now) != 0) now = (zonda_file_id){ 0 };
        if (kept.fmt && (!film || strcmp(path, kept_path) != 0 || !same_file(&now, &kept_stat))) source_close(&kept);
        c.film = film;
        if (path[0]) {
            decode_clip(l, job, path, from, until, &c, &room, &kept, &kept_last);
            if (!film) source_close(&kept);
            memcpy(kept_path, path, sizeof(path));
            kept_stat = now;
        } else {
            free(room.bytes);
            room = (Room){ 0 };
        }
        zonda_mutex_lock(&l->mu);
        if (atomic_load_explicit(&l->job, memory_order_relaxed) == job) l->done = true;
    }
    zonda_mutex_unlock(&l->mu);
    source_close(&kept);
    sws_free_context(&c.sws);
    free(room.bytes);
    return NULL;
}

uint64_t player_lanes(void) { return LANES; }
uint64_t player_film_lanes(void) { return MAX_LANES; }

// Another number at every call, higher than all before it.
uint64_t player_film_round(void) {
    static _Atomic uint64_t last;
    return ++last;
}

// How many lanes of a film decode at the same time. Files opened from now on get as many threads as that leaves.
void player_film_share(uint64_t decoders) {
    atomic_store_explicit(&film_decoders, decoders ? decoders : 1, memory_order_relaxed);
}

static void start(uint64_t i, const uint8_t *path, uint64_t len, int64_t from, int64_t until, bool film) {
    if (i >= MAX_LANES) return;
    Lane *l = &lanes[i];
    if (!l->started && (!path || len == 0)) return; // it holds nothing
    if (!l->init) {
        zonda_mutex_init(&l->mu);
        zonda_cond_init(&l->cv);
        l->init = true;
    }
    if (!l->started) {
        l->started = zonda_thread_create(&l->thread, lane_main, l) == 0;
    }
    zonda_mutex_lock(&l->mu);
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
    l->film = film;
    zonda_cond_signal(&l->cv);
    zonda_mutex_unlock(&l->mu);
}

// Starts lane `i` on a clip: its pictures for the source times `from` to `until`. Whatever the lane
// held is dropped, and the file opens in the background. An empty path only drops it.
void player_lane_start(uint64_t i, const uint8_t *path, uint64_t len, int64_t from, int64_t until) {
    start(i, path, len, from, until, false);
}

// The same for a film: the pictures are those that apps/frames makes for apps/render. The lane keeps
// the file open, so that the next start on it only seeks.
void player_film_lane_start(uint64_t i, const uint8_t *path, uint64_t len, int64_t from, int64_t until) {
    start(i, path, len, from, until, true);
}

// The lane's next picture: 0 not decoded yet, 1 ready and it starts at `*at`, 2 there are no more.
uint64_t player_lane_next(uint64_t i, int64_t *at) {
    if (i >= MAX_LANES) return 2;
    Lane *l = &lanes[i];
    if (!l->init) return 2;
    zonda_mutex_lock(&l->mu);
    uint64_t state = l->count ? 1 : l->done ? 2 : 0;
    if (l->count && at) *at = l->q[l->head].at;
    zonda_mutex_unlock(&l->mu);
    return state;
}

// Waits until the lane's next picture is decoded or there is none, for `ns` at most.
void player_lane_wait(uint64_t i, uint64_t ns) {
    int64_t at;
    for (uint64_t end = zonda_mono_ns() + ns; player_lane_next(i, &at) == 0 && zonda_mono_ns() < end;) zonda_sleep_ns(200000ULL);
}

// Makes the next picture, which must be ready, the one that `player_lane_show` shows.
void player_lane_take(uint64_t i) {
    if (i >= MAX_LANES) return;
    Lane *l = &lanes[i];
    if (!l->init) return;
    zonda_mutex_lock(&l->mu);
    discard(l, &l->shown);
    if (l->count > 0) {
        l->shown = l->q[l->head];
        l->q[l->head] = (Picture){ 0 };
        // One that is still being written is no use any more, and goes back when that is done.
        if (!pack_ready(l->shown.pack)) l->shown.pack = 0;
        l->head = (l->head + 1) % QUEUE;
        l->count--;
        zonda_cond_signal(&l->cv);
    }
    zonda_mutex_unlock(&l->mu);
}

// Size and, after player_hash_pictures(), contents of the picture taken last.
void player_lane_facts(uint64_t i, uint64_t *width, uint64_t *height, uint64_t *hash) {
    if (i >= MAX_LANES) {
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

// Size and colours of a film's picture taken last. 0: there is none.
uint64_t player_film_facts(uint64_t i, uint64_t *width, uint64_t *height, uint64_t *bt601, uint64_t *full) {
    const AVFrame *f = i < MAX_LANES ? lanes[i].shown.f : NULL;
    if (!f) return 0;
    *width = (uint64_t)f->width;
    *height = (uint64_t)f->height;
    *bt601 = f->colorspace == AVCOL_SPC_BT470BG;
    *full = f->color_range == AVCOL_RANGE_JPEG;
    return 1;
}

static void copy_rows(uint8_t *to, const uint8_t *from, int stride, size_t w, size_t h) {
    if ((size_t)stride == w) { memcpy(to, from, w * h); return; }
    for (size_t y = 0; y < h; y++) memcpy(to + y * w, from + (ptrdiff_t)y * stride, w);
}

// Copies the planes of a film's picture taken last, without gaps between the rows. 0: they don't fit.
uint64_t player_film_copy(uint64_t i, uint8_t *y, uint64_t y_len, uint8_t *u, uint64_t u_len, uint8_t *v, uint64_t v_len) {
    const AVFrame *f = i < MAX_LANES ? lanes[i].shown.f : NULL;
    if (!f || !valid_yuv420_planes(f)) return 0;
    size_t w = (size_t)f->width, h = (size_t)f->height, cw = (w + 1) / 2, ch = (h + 1) / 2;
    if (y_len < w * h || u_len < cw * ch || v_len < cw * ch) return 0;
    copy_rows(y, f->data[0], f->linesize[0], w, h);
    copy_rows(u, f->data[1], f->linesize[1], cw, ch);
    copy_rows(v, f->data[2], f->linesize[2], cw, ch);
    return 1;
}

// wgpu's own types, as in webgpu.h.
typedef struct { void *texture; uint32_t mip, x, y, z, aspect; } TextureCopy;
typedef struct { uint64_t offset; uint32_t bytes_per_row, rows; } BufferLayout;
typedef struct { uint32_t w, h, layers; } Extent;
void wgpuQueueWriteTexture(void *queue, const TextureCopy *to, const void *data, size_t size, const BufferLayout *layout, const Extent *extent);

// Writes the picture taken last into three textures of its size, without a copy in between.
uint64_t player_film_write(uint64_t i, void *queue, void *y, void *u, void *v) {
    const AVFrame *f = i < MAX_LANES ? lanes[i].shown.f : NULL;
    if (!f || !valid_yuv420_planes(f) || !queue || !y || !u || !v) return 0;
    void *const to[3] = { y, u, v };
    for (int p = 0; p < 3; p++) {
        uint32_t w = (uint32_t)(p ? (f->width + 1) / 2 : f->width), h = (uint32_t)(p ? (f->height + 1) / 2 : f->height), stride = (uint32_t)f->linesize[p];
        wgpuQueueWriteTexture(queue, &(TextureCopy){ .texture = to[p], .aspect = 1 }, f->data[p], (size_t)stride * (h - 1) + w,
                              &(BufferLayout){ .bytes_per_row = stride, .rows = h }, &(Extent){ w, h, 1 });
    }
    return 1;
}

// The lanes that found no buffer for a picture try again.
void lanes_wake_starved(void) {
    for (int i = 0; i < MAX_LANES; i++) {
        Lane *l = &lanes[i];
        if (!l->started) continue;
        zonda_mutex_lock(&l->mu);
        if (l->starved) { l->starved = false; zonda_cond_signal(&l->cv); }
        zonda_mutex_unlock(&l->mu);
    }
}

// Takes the buffer that has the picture taken last, for a copy in the next frame: rows of Y at `*y_stride`, right after them U and then V at
// `*uv_stride`. It stays as it is until `player_film_submitted`. 0: that picture has to be written.
uint64_t player_film_packed(uint64_t i, uint64_t *buffer, uint64_t *y_stride, uint64_t *uv_stride) {
    return i < MAX_LANES && lanes[i].shown.f && pack_take(lanes[i].shown.pack, lanes[i].shown.f, buffer, y_stride, uv_stride);
}

void player_hash_pictures(void) { atomic_store_explicit(&hashing, true, memory_order_release); }

static uint64_t upload(uint64_t host, uint64_t slot, const uint8_t *const planes[3], const uint32_t strides[3], uint32_t w, uint32_t h) {
    uint64_t t0 = zonda_mono_ns();
    if (!blood_ui_upload_external_yuv420(host, slot, planes, strides, w, h)) return 0;
    uint64_t took = zonda_mono_ns() - t0;
    return took ? took : 1;
}

// Uploads the picture taken last. Returns the time that took in ns, 0 when the window refused it.
uint64_t player_lane_show(uint64_t i, uint64_t host, uint64_t slot) {
    if (i >= MAX_LANES) return 0;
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
    zonda_thread_t thread;
    bool started;
    zonda_mutex_t mu;
    zonda_cond_t cv;
    _Atomic bool quit;
    _Atomic uint64_t cue; // raised when what is queued and decoded stops being wanted
    uint64_t writing;     // the thread's own: the cue it decodes for
    Window q[WINDOWS];
    int head, count;
} W = { .mu = ZONDA_MUTEX_INIT, .cv = ZONDA_COND_INIT };

// For the sound thread: whether the player closes or went elsewhere.
static bool stale(void) { return atomic_load(&W.quit) || atomic_load(&W.cue) != W.writing; }

static bool sound_gone(const void *who, uint64_t job) { (void)who; (void)job; return stale(); }

// Writes to the ring as it drains. NULL: silence. False: it is not wanted any more.
static bool feed(const float *stereo, int64_t frames) {
    while (frames > 0) {
        if (stale()) return false;
        uint32_t n = ring_space();
        if (n > frames) n = (uint32_t)frames;
        if (n == 0) { zonda_sleep_ns(5000000ULL); continue; }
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

static bool feed_limited(void *to, float *stereo, int64_t frames) {
    (void)to;
    for (int64_t i = 0; i < frames * 2; i++) stereo[i] = limit(stereo[i]);
    return feed(stereo, frames);
}

// Feeds the window's samples. False: nothing was fed, because the seek went past the window's start.
static bool decode_window(Decoding *d) {
    AVFrame *f = av_frame_alloc();
    Decoded r = MORE;
    while (f && r == MORE && d->at < d->until && !stale()) r = decoding_step(d, f);
    if (r == ENDED && !stale()) decoding_flush(d);
    av_frame_free(&f);
    return r != MISSED;
}

static void play_window(const Window *w) {
    if (w->count <= 0) return;
    Decoding d = { .from = w->from, .until = w->from + w->count, .sink = feed_limited, .src.gone = sound_gone };
    if (!stale() && w->path[0] && decoding_open(&d, w->path)) {
        if (!decode_window(&d) && !stale() && decoding_restart(&d, w->path)) decode_window(&d);
    }
    int64_t fed = d.at < d.from ? 0 : d.at < d.until ? d.at - d.from : w->count;
    feed(NULL, w->count - fed); // no sound stream, or sound that ends before the picture
    decoding_close(&d);
}

static void *sound_main(void *arg) {
    (void)arg;
    static Window w;
    for (;;) {
        zonda_mutex_lock(&W.mu);
        while (!W.count && !atomic_load(&W.quit)) zonda_cond_wait(&W.cv, &W.mu);
        bool quit = atomic_load(&W.quit);
        if (!quit && W.count) { w = W.q[W.head]; W.head = (W.head + 1) % WINDOWS; W.count--; }
        uint64_t cue = atomic_load(&W.cue);
        zonda_mutex_unlock(&W.mu);
        if (quit) return NULL;
        if (cue != W.writing) { W.writing = cue; ring_cue(cue); }
        play_window(&w);
    }
}

// Stops the sound and forgets the windows. Those added next belong to `cue`.
void player_sound_cue(uint64_t cue) {
    ring_stop();
    zonda_mutex_lock(&W.mu);
    W.count = 0;
    atomic_store(&W.cue, cue);
    zonda_mutex_unlock(&W.mu);
}

// Queues the next `count` samples of the timeline: those of the file at `path` from sample `from`
// on, or silence without a path. False: the queue is full.
uint64_t player_sound_add(const uint8_t *path, uint64_t len, int64_t from, int64_t count) {
    zonda_mutex_lock(&W.mu);
    if (!W.started) W.started = zonda_thread_create(&W.thread, sound_main, NULL) == 0;
    if (!W.started) { zonda_mutex_unlock(&W.mu); return 0; }
    bool room = W.count < WINDOWS;
    if (room) {
        Window *w = &W.q[(W.head + W.count++) % WINDOWS];
        if (!path || len >= sizeof(w->path)) len = 0;
        if (len > 0) memcpy(w->path, path, len);
        w->path[len] = 0;
        w->from = from;
        w->count = count;
        zonda_cond_signal(&W.cv);
    }
    zonda_mutex_unlock(&W.mu);
    return room;
}

// Stops every thread. The player can be used again afterwards.
void player_decode_close(void) {
    zonda_mutex_lock(&W.mu);
    atomic_store(&W.quit, true);
    zonda_cond_signal(&W.cv);
    zonda_mutex_unlock(&W.mu);
    if (W.started) zonda_thread_join(W.thread);
    W.started = false;
    atomic_store(&W.quit, false);
    W.head = W.count = 0;
    atomic_store(&W.cue, 0);
    W.writing = 0;
    for (int i = 0; i < MAX_LANES; i++) {
        Lane *l = &lanes[i];
        if (!l->started) continue;
        zonda_mutex_lock(&l->mu);
        l->quit = true;
        atomic_store_explicit(&l->job, atomic_load_explicit(&l->job, memory_order_relaxed) + 1, memory_order_release);
        zonda_cond_signal(&l->cv);
        zonda_mutex_unlock(&l->mu);
    }
    for (int i = 0; i < MAX_LANES; i++) {
        Lane *l = &lanes[i];
        if (l->started) zonda_thread_join(l->thread);
        empty(l);
        drop(&l->shown);
        for (int j = 0; j < l->trashed; j++) av_frame_free(&l->trash[j]);
        if (l->init) {
            zonda_cond_destroy(&l->cv);
            zonda_mutex_destroy(&l->mu);
        }
        *l = (Lane){ 0 };
    }
}
