// C23 FFmpeg YUV420p decoder and OS test helpers for `render_check` only.
// `apps/render` itself stays strictly decoupled from FFmpeg (ADR-0001).
#define _GNU_SOURCE

#include <errno.h>
#include <fcntl.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

#include <libavcodec/avcodec.h>
#include <libavformat/avformat.h>
#include <libavutil/frame.h>
#include <libavutil/log.h>
#include <libavutil/pixfmt.h>
#include <libavutil/rational.h>
#include <libswscale/swscale.h>

#include "../media_open/media_open.h"

static const int64_t TICKS_PER_SECOND = 705600000LL;

static char *dup_path(const uint8_t *ptr, size_t len) {
    char *s = malloc(len + 1);
    if (!s) return NULL;
    if (len > 0 && ptr) memcpy(s, ptr, len);
    s[len] = '\0';
    return s;
}

static bool ts_to_ticks_checked(int64_t ts, AVRational tb, int64_t *out) {
    if (ts == AV_NOPTS_VALUE || tb.den <= 0 || tb.num <= 0) return false;
    __int128 num = (__int128)ts * (__int128)tb.num * (__int128)TICKS_PER_SECOND;
    __int128 den = (__int128)tb.den;
    __int128 q = (num >= 0) ? ((num + den / 2) / den) : ((num - den / 2) / den);
    if (q < (__int128)INT64_MIN || q > (__int128)INT64_MAX) return false;
    *out = (int64_t)q;
    return true;
}

static bool checked_sub_i64(int64_t a, int64_t b, int64_t *out) {
    __int128 diff = (__int128)a - (__int128)b;
    if (diff < (__int128)INT64_MIN || diff > (__int128)INT64_MAX) return false;
    *out = (int64_t)diff;
    return true;
}

static bool rcheck_frame_ticks(const AVFrame *frame, AVRational tb, int64_t start_ticks, int64_t *out_ticks) {
    int64_t fpts = (frame->best_effort_timestamp != AV_NOPTS_VALUE)
                       ? frame->best_effort_timestamp
                       : frame->pts;
    int64_t abs_ticks = 0;
    if (!ts_to_ticks_checked(fpts, tb, &abs_ticks)) return false;
    return checked_sub_i64(abs_ticks, start_ticks, out_ticks);
}

typedef struct YuvDecodeOut {
    uint32_t width;
    uint32_t height;
    uint32_t y_stride;
    uint32_t uv_stride;
    uint32_t color_space; // 0 = Bt709, 1 = Bt601
    uint32_t color_range; // 0 = Limited, 1 = Full
} YuvDecodeOut;

static uint32_t map_space(enum AVColorSpace sp) {
    if (sp == AVCOL_SPC_BT470BG || sp == AVCOL_SPC_SMPTE170M) return 1u;
    return 0u;
}

static uint32_t map_range(enum AVColorRange rng, enum AVPixelFormat fmt) {
    if (rng == AVCOL_RANGE_JPEG) return 1u;
    if (rng == AVCOL_RANGE_MPEG) return 0u;
    if (fmt == AV_PIX_FMT_YUVJ411P || fmt == AV_PIX_FMT_YUVJ420P ||
        fmt == AV_PIX_FMT_YUVJ422P || fmt == AV_PIX_FMT_YUVJ440P ||
        fmt == AV_PIX_FMT_YUVJ444P) {
        return 1u;
    }
    return 0u;
}

static int32_t rcheck_copy_frame_yuv420p(
    const AVFrame *best,
    enum AVColorSpace dctx_colorspace,
    enum AVColorRange dctx_color_range,
    YuvDecodeOut *out,
    uint8_t *y_buf,
    size_t y_cap,
    uint8_t *u_buf,
    size_t u_cap,
    uint8_t *v_buf,
    size_t v_cap
) {
    if (!best || best->width <= 0 || best->height <= 0) return -9;
    uint32_t w = (uint32_t)best->width;
    uint32_t h = (uint32_t)best->height;
    uint32_t uv_w = (w + 1u) / 2u;
    uint32_t uv_h = (h + 1u) / 2u;
    size_t need_y = (size_t)w * (size_t)h;
    size_t need_uv = (size_t)uv_w * (size_t)uv_h;
    if (need_y > y_cap || need_uv > u_cap || need_uv > v_cap) {
        return -8;
    }

    const AVFrame *src = best;
    AVFrame *conv = NULL;
    struct SwsContext *sws = NULL;
    enum AVPixelFormat orig_fmt = (enum AVPixelFormat)best->format;
    if (orig_fmt != AV_PIX_FMT_YUV420P && orig_fmt != AV_PIX_FMT_YUVJ420P) {
        if (orig_fmt == AV_PIX_FMT_NONE || !sws_isSupportedInput(orig_fmt)) {
            return -9;
        }
        conv = av_frame_alloc();
        if (!conv) return -9;
        conv->format = AV_PIX_FMT_YUV420P;
        conv->width = best->width;
        conv->height = best->height;
        if (av_frame_get_buffer(conv, 1) < 0) {
            av_frame_free(&conv);
            return -9;
        }
        sws = sws_getContext(
            best->width, best->height, orig_fmt,
            best->width, best->height, AV_PIX_FMT_YUV420P,
            SWS_BILINEAR, NULL, NULL, NULL
        );
        if (!sws) {
            av_frame_free(&conv);
            return -9;
        }
        int scaled = sws_scale(
            sws, (const uint8_t *const *)best->data, best->linesize,
            0, best->height, conv->data, conv->linesize
        );
        if (scaled <= 0) {
            sws_freeContext(sws);
            av_frame_free(&conv);
            return -9;
        }
        src = conv;
    }

    if (!src->data[0] || !src->data[1] || !src->data[2] ||
        src->linesize[0] < (int)w || src->linesize[1] < (int)uv_w || src->linesize[2] < (int)uv_w) {
        if (sws) sws_freeContext(sws);
        if (conv) av_frame_free(&conv);
        return -9;
    }

    for (uint32_t r = 0; r < h; r++) {
        memcpy(y_buf + (size_t)r * (size_t)w, src->data[0] + (size_t)r * (size_t)src->linesize[0], w);
    }
    for (uint32_t r = 0; r < uv_h; r++) {
        memcpy(u_buf + (size_t)r * (size_t)uv_w, src->data[1] + (size_t)r * (size_t)src->linesize[1], uv_w);
        memcpy(v_buf + (size_t)r * (size_t)uv_w, src->data[2] + (size_t)r * (size_t)src->linesize[2], uv_w);
    }
    enum AVColorSpace sp = (best->colorspace != AVCOL_SPC_UNSPECIFIED) ? best->colorspace : dctx_colorspace;
    enum AVColorRange rng = (best->color_range != AVCOL_RANGE_UNSPECIFIED) ? best->color_range : dctx_color_range;
    out->width = w;
    out->height = h;
    out->y_stride = w;
    out->uv_stride = uv_w;
    out->color_space = map_space(sp);
    out->color_range = map_range(rng, orig_fmt);
    if (sws) sws_freeContext(sws);
    if (conv) av_frame_free(&conv);
    return 0;
}

int32_t rcheck_decode_yuv420p_at(
    const uint8_t *path_ptr,
    size_t path_len,
    int64_t target_ticks,
    YuvDecodeOut *out,
    uint8_t *y_buf,
    size_t y_cap,
    uint8_t *u_buf,
    size_t u_cap,
    uint8_t *v_buf,
    size_t v_cap
) {
    memset(out, 0, sizeof(*out));
    av_log_set_level(AV_LOG_QUIET);

    char *path = dup_path(path_ptr, path_len);
    if (!path) return -1;

    AVFormatContext *ictx = NULL;
    int opened = media_open(&ictx, path, NULL, 0);
    free(path);
    if (opened < 0) return -2;

    int vidx = av_find_best_stream(ictx, AVMEDIA_TYPE_VIDEO, -1, -1, NULL, 0);
    if (vidx < 0) {
        avformat_close_input(&ictx);
        return -4;
    }

    AVStream *st = ictx->streams[vidx];
    const AVCodec *dec = avcodec_find_decoder(st->codecpar->codec_id);
    if (!dec) {
        avformat_close_input(&ictx);
        return -5;
    }
    AVCodecContext *dctx = avcodec_alloc_context3(dec);
    if (!dctx || avcodec_parameters_to_context(dctx, st->codecpar) < 0 || avcodec_open2(dctx, dec, NULL) < 0) {
        avcodec_free_context(&dctx);
        avformat_close_input(&ictx);
        return -6;
    }

    int64_t start_ticks = 0;
    bool have_start = false;
    if (st->start_time != AV_NOPTS_VALUE) {
        have_start = ts_to_ticks_checked(st->start_time, st->time_base, &start_ticks);
    }
    if (!have_start && ictx->start_time != AV_NOPTS_VALUE) {
        have_start = ts_to_ticks_checked(ictx->start_time, (AVRational){1, AV_TIME_BASE}, &start_ticks);
    }
    if (!have_start) {
        start_ticks = 0;
    }

    AVPacket *pkt = av_packet_alloc();
    AVFrame *frame = av_frame_alloc();
    AVFrame *best = av_frame_alloc();
    if (!pkt || !frame || !best) {
        av_frame_free(&best);
        av_frame_free(&frame);
        av_packet_free(&pkt);
        avcodec_free_context(&dctx);
        avformat_close_input(&ictx);
        return -9;
    }
    bool have_best = false;

    while (av_read_frame(ictx, pkt) >= 0) {
        if (pkt->stream_index == vidx) {
            if (avcodec_send_packet(dctx, pkt) >= 0) {
                while (avcodec_receive_frame(dctx, frame) >= 0) {
                    int64_t fticks = 0;
                    bool has_ts = rcheck_frame_ticks(frame, st->time_base, start_ticks, &fticks);
                    if (!have_best || (has_ts && fticks <= target_ticks)) {
                        av_frame_unref(best);
                        have_best = (av_frame_ref(best, frame) == 0);
                    }
                    if (has_ts && fticks >= target_ticks) {
                        av_packet_unref(pkt);
                        goto done;
                    }
                }
            }
        }
        av_packet_unref(pkt);
    }

    avcodec_send_packet(dctx, NULL);
    while (avcodec_receive_frame(dctx, frame) >= 0) {
        int64_t fticks = 0;
        bool has_ts = rcheck_frame_ticks(frame, st->time_base, start_ticks, &fticks);
        if (!have_best || (has_ts && fticks <= target_ticks)) {
            av_frame_unref(best);
            have_best = (av_frame_ref(best, frame) == 0);
        }
    }

done:;
    int32_t rc = -7;
    if (have_best) {
        rc = rcheck_copy_frame_yuv420p(
            best, dctx->colorspace, dctx->color_range,
            out, y_buf, y_cap, u_buf, u_cap, v_buf, v_cap
        );
    }

    av_frame_free(&best);
    av_frame_free(&frame);
    av_packet_free(&pkt);
    avcodec_free_context(&dctx);
    avformat_close_input(&ictx);
    return rc;
}

int64_t rcheck_vmrss_kb(void) {
    FILE *f = fopen("/proc/self/status", "r");
    if (!f) return -1;
    char line[256];
    int64_t kb = -1;
    while (fgets(line, sizeof(line), f)) {
        if (strncmp(line, "VmRSS:", 6) == 0) {
            long long val = 0;
            if (sscanf(line + 6, "%lld", &val) == 1) {
                kb = (int64_t)val;
            }
            break;
        }
    }
    fclose(f);
    return kb;
}

int32_t rcheck_set_mtime_ns(const uint8_t *path_ptr, size_t path_len, int64_t ns) {
    char *path = dup_path(path_ptr, path_len);
    if (!path) return -1;
    struct timespec ts[2];
    ts[0].tv_sec = 0;
    ts[0].tv_nsec = UTIME_OMIT;
    ts[1].tv_sec = (time_t)(ns / 1000000000LL);
    ts[1].tv_nsec = (long)(ns % 1000000000LL);
    if (ts[1].tv_nsec < 0) {
        ts[1].tv_sec -= 1;
        ts[1].tv_nsec += 1000000000L;
    }
    int rc = utimensat(AT_FDCWD, path, ts, 0);
    free(path);
    return (rc == 0) ? 0 : -errno;
}

int32_t rcheck_symlink(const uint8_t *target_ptr, size_t target_len, const uint8_t *link_ptr, size_t link_len) {
    char *t = dup_path(target_ptr, target_len);
    char *l = dup_path(link_ptr, link_len);
    if (!t || !l) { free(t); free(l); return -1; }
    int rc = symlink(t, l);
    free(t);
    free(l);
    return (rc == 0) ? 0 : -errno;
}
