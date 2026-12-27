#include "source.h"
#include "../media_open/media_open.h"
#include "../media_open/ffmpeg_once.h"

#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define MAX_INVALID 64

// Rounds to the nearest tick, a half away from zero. False: it does not fit.
static bool to_ticks(int64_t pts, AVRational tb, int64_t *out) {
    if (tb.num <= 0 || tb.den <= 0) return false;
    __int128 n = (__int128)pts * tb.num * TICKS, half = tb.den / 2;
    n = (n < 0 ? n - half : n + half) / tb.den;
    *out = (int64_t)n;
    return n >= INT64_MIN && n <= INT64_MAX;
}

void source_close(Source *s) {
    av_packet_free(&s->packet);
    avcodec_free_context(&s->dec);
    media_close_mem(&s->fmt);
}

bool same_file(const zonda_file_id *a, const zonda_file_id *b) {
    return a->dev == b->dev && a->ino == b->ino && a->size == b->size
        && a->mtime_sec == b->mtime_sec && a->mtime_nsec == b->mtime_nsec;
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

static bool source_init_opened(
    Source *s, const char *label, enum AVMediaType type, int threads,
    uint64_t max_pixels, int r, const char *why
) {
    if (r >= 0 && (s->stream = pick_stream(s->fmt, type)) >= 0) {
        const AVStream *st = s->fmt->streams[s->stream];
        const AVCodec *codec = avcodec_find_decoder(st->codecpar->codec_id);
        s->tb = st->time_base;
        s->dec = avcodec_alloc_context3(codec);
        r = s->dec ? avcodec_parameters_to_context(s->dec, st->codecpar) : AVERROR(ENOMEM);
        if (r >= 0 && type == AVMEDIA_TYPE_VIDEO) {
#ifdef ZONDA_TSAN_SINGLE_THREAD_DECODE
            (void)threads;
            s->dec->thread_count = 1;
#else
            s->dec->thread_count = threads;
#endif
            uint64_t cap_pixels = (max_pixels > 0 && max_pixels < MAX_CODED_PIXELS) ? max_pixels : MAX_CODED_PIXELS;
            if (cap_pixels <= (uint64_t)INT64_MAX) s->dec->max_pixels = (int64_t)cap_pixels;
        }
        if (r >= 0) r = avcodec_open2(s->dec, codec, NULL);
        if (r >= 0 && type == AVMEDIA_TYPE_AUDIO && (s->dec->sample_rate <= 0 || s->dec->ch_layout.nb_channels <= 0)) r = AVERROR(EINVAL);
        if (r >= 0 && type == AVMEDIA_TYPE_VIDEO) {
            uint64_t cap_pixels = (max_pixels > 0 && max_pixels < MAX_CODED_PIXELS) ? max_pixels : MAX_CODED_PIXELS;
            if (s->dec->width <= 0 || s->dec->height <= 0 ||
                s->dec->width > MAX_CODED_DIM || s->dec->height > MAX_CODED_DIM ||
                (uint64_t)s->dec->width * (uint64_t)s->dec->height > cap_pixels) {
                r = AVERROR(EINVAL);
            }
        }
        if (r >= 0 && s->packet && find_start(s, type)) return true;
        if (r >= 0) r = AVERROR(ERANGE);
    }
    if (r < 0) fprintf(stderr, "player: %s: %s\n", label, why[0] ? why : av_err2str(r));
    s->error = r < 0 ? r : AVERROR_STREAM_NOT_FOUND;
    source_close(s);
    return false;
}

bool source_open_bounded(
    Source *s, const char *path, enum AVMediaType type, int threads,
    uint64_t max_pixels, const AVIOInterruptCB *interrupt_cb
) {
    *s = (Source){ .packet = av_packet_alloc(), .gone = s->gone, .who = s->who, .job = s->job };
    zonda_ffmpeg_quiet_once(); // like Rust; what matters is printed below
    uint64_t open_cap = (type == AVMEDIA_TYPE_VIDEO && (max_pixels == 0 || max_pixels > MAX_CODED_PIXELS))
        ? MAX_CODED_PIXELS
        : max_pixels;
    char why[AV_ERROR_MAX_STRING_SIZE] = "";
    int r = media_open_bounded(&s->fmt, path, open_cap, interrupt_cb, why, sizeof(why));
    return source_init_opened(s, path, type, threads, open_cap, r, why);
}

bool source_open(Source *s, const char *path, enum AVMediaType type, int threads) {
    return source_open_bounded(s, path, type, threads, 0, NULL);
}

bool source_open_mem(Source *s, const uint8_t *data, size_t len, enum AVMediaType type, int threads) {
    *s = (Source){ .packet = av_packet_alloc(), .gone = s->gone, .who = s->who, .job = s->job };
    zonda_ffmpeg_quiet_once();
    char why[AV_ERROR_MAX_STRING_SIZE] = "";
    int r = media_open_mem(&s->fmt, data, len, why, sizeof(why));
    return source_init_opened(s, "<memory>", type, threads, 0, r, why);
}

bool source_seek(Source *s, int64_t at) {
    __int128 num = ((__int128)s->start + at) * 1000000;
    __int128 us = num / TICKS - (num % TICKS < 0);
    if (us < INT64_MIN || us > INT64_MAX) return false;
    if (avformat_seek_file(s->fmt, -1, INT64_MIN, (int64_t)us, (int64_t)us, 0) < 0) return false;
    avcodec_flush_buffers(s->dec);
    s->drained = false;
    s->error = 0;
    return true;
}

bool source_next(Source *s, AVFrame *f) {
    int bad_read = 0, bad_send = 0;
    for (;;) {
        if (s->gone(s->who, s->job)) return false;
        int r = avcodec_receive_frame(s->dec, f);
        if (r >= 0) return true;
        if (r == AVERROR_EOF || s->drained) return false;
        r = av_read_frame(s->fmt, s->packet);
        if (r == AVERROR_INVALIDDATA) {
            if (++bad_read >= MAX_INVALID) { s->error = r; return false; }
            continue;
        }
        bad_read = 0;
        s->drained = r < 0;
        if (r < 0 && r != AVERROR_EOF) s->error = r;
        if (r >= 0 && s->packet->stream_index == s->stream) s->fed = true;
        if (r < 0 || s->packet->stream_index == s->stream) {
            int sr = avcodec_send_packet(s->dec, r < 0 ? NULL : s->packet);
            if (sr == AVERROR_INVALIDDATA) {
                if (++bad_send >= MAX_INVALID) { s->error = sr; av_packet_unref(s->packet); return false; }
            } else if (sr >= 0) {
                bad_send = 0;
            }
        }
        av_packet_unref(s->packet);
    }
}

bool frame_time(const Source *s, const AVFrame *f, bool any, int64_t last, int64_t step, int64_t *out) {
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

// ---- Sound

// Resamples `f` (NULL: what the resampler still holds) and hands over the part inside the window.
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
        if (first < end && !d->sink(d->to, d->buf + (first - at) * 2, end - first)) return false;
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

bool decoding_open(Decoding *d, const char *path) {
    if (!source_open(&d->src, path, AVMEDIA_TYPE_AUDIO, 0)) return false;
    int64_t target = d->from * SAMPLE_TICKS - (d->early ? d->early : TICKS / 10);
    d->seeked = target > 0 && source_seek(&d->src, target);
    return true;
}

bool decoding_open_mem(Decoding *d, const uint8_t *data, size_t len) {
    if (!source_open_mem(&d->src, data, len, AVMEDIA_TYPE_AUDIO, 0)) return false;
    int64_t target = d->from * SAMPLE_TICKS - (d->early ? d->early : TICKS / 10);
    d->seeked = target > 0 && source_seek(&d->src, target);
    return true;
}

Decoded decoding_step(Decoding *d, AVFrame *f) {
    do {
        if (!source_next(&d->src, f)) return d->any || !d->seeked ? ENDED : MISSED;
    } while (f->nb_samples == 0);
    if (!d->any && d->seeked) {
        int64_t pts = f->best_effort_timestamp != AV_NOPTS_VALUE ? f->best_effort_timestamp : f->pts, t = 0;
        if (pts == AV_NOPTS_VALUE || !to_ticks(pts, d->src.tb, &t)) return MISSED;
        __int128 diff = (__int128)t - d->src.start;
        __int128 q = diff / SAMPLE_TICKS - (diff % SAMPLE_TICKS < 0);
        if (q < INT64_MIN || q > INT64_MAX || (int64_t)q > d->from) return MISSED;
        d->at = (int64_t)q;
    }
    d->any = true;
    return fit_resampler(d, f) && resample(d, f) ? MORE : BROKEN;
}

void decoding_flush(Decoding *d) {
    if (d->any && d->at < d->until && d->swr) resample(d, NULL);
}

bool decoding_restart(Decoding *d, const char *path) {
    d->at = 0;
    d->any = d->seeked = false;
    swr_free(&d->swr);
    if (source_seek(&d->src, 0)) return true;
    source_close(&d->src);
    return !d->src.gone(d->src.who, d->src.job) && source_open(&d->src, path, AVMEDIA_TYPE_AUDIO, 0);
}

void decoding_close(Decoding *d) {
    source_close(&d->src);
    swr_free(&d->swr);
    av_channel_layout_uninit(&d->layout);
    av_freep(&d->buf);
}

static bool dominates_matrix(int64_t m0, int64_t m1, int64_t n0, int64_t n1) {
    int64_t a = llabs(m0), b = llabs(m1), c = llabs(n0), d = llabs(n1);
    int64_t least = a < b ? a : b, worst = c > d ? c : d;
    return least > 0 && worst * 64 <= least;
}

Turned turned_by(const AVStream *st) {
    const AVPacketSideData *sd = av_packet_side_data_get(
        st->codecpar->coded_side_data, st->codecpar->nb_coded_side_data, AV_PKT_DATA_DISPLAYMATRIX);
    int32_t m[5];
    if (!sd || !sd->data || sd->size < sizeof(m)) return (Turned){ 0 };
    memcpy(m, sd->data, sizeof(m));
    if (dominates_matrix(m[0], m[4], m[1], m[3])) return (Turned){ false, m[0] < 0, m[4] < 0 };
    if (dominates_matrix(m[1], m[3], m[0], m[4])) return (Turned){ true, m[1] < 0, m[3] < 0 };
    return (Turned){ 0 };
}

void turn_plane(uint8_t *to, int to_stride, const uint8_t *from, int stride, int w, int h, Turned t) {
    enum { ROWS = 8 }; // of the source at a time, so that its lines stay in the cache
    int out_h = t.transpose ? w : h;
    for (int first = 0; t.transpose && first < h; first += ROWS)
        for (int y = 0; y < out_h; y++)
            for (int k = first, x = t.reverse_columns ? w - 1 - y : y; k < h && k < first + ROWS; k++)
                to[(ptrdiff_t)y * to_stride + (t.reverse_rows ? h - 1 - k : k)] = from[(ptrdiff_t)k * stride + x];
    for (int y = 0; !t.transpose && y < h; y++) {
        const uint8_t *row = from + (ptrdiff_t)(t.reverse_rows ? h - 1 - y : y) * stride;
        uint8_t *out = to + (ptrdiff_t)y * to_stride;
        if (!t.reverse_columns) memcpy(out, row, (size_t)w);
        else for (int x = 0; x < w; x++) out[w - 1 - x] = row[x];
    }
}
