// C23 FFmpeg probe/decode and OS test helpers for `encode_check`.
#define _GNU_SOURCE

#include <errno.h>
#include <math.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

#include <libavcodec/avcodec.h>
#include <libavformat/avformat.h>
#include <libavutil/channel_layout.h>
#include <libavutil/frame.h>
#include <libavutil/log.h>
#include <libavutil/pixfmt.h>
#include <libavutil/rational.h>
#include <libavutil/samplefmt.h>
#include <libswresample/swresample.h>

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

static bool probe_frame_ticks(const AVFrame *frame, AVRational tb, int64_t *out_ticks) {
    int64_t fpts = (frame->best_effort_timestamp != AV_NOPTS_VALUE)
                       ? frame->best_effort_timestamp
                       : frame->pts;
    return ts_to_ticks_checked(fpts, tb, out_ticks);
}

typedef struct VideoProbeOut {
    uint32_t width;
    uint32_t height;
    uint32_t fps_num;
    uint32_t fps_den;
    uint32_t is_yuv420p;
    uint32_t color_space;
    uint32_t color_range;
    uint32_t color_primaries;
    uint32_t color_trc;
    uint32_t pts_equals_dts_all;
    uint64_t frame_count;
    int64_t duration_ticks;
    int64_t first_pts;
    int64_t last_pts;
    int64_t min_pts_step;
    int64_t max_pts_step;
    int32_t tb_num;
    int32_t tb_den;
} VideoProbeOut;

typedef struct PtsStepStats {
    uint64_t pkt_count;
    bool have_step;
    int64_t prev_pts;
    int64_t first_pts;
    int64_t last_pts;
    int64_t min_step;
    int64_t max_step;
} PtsStepStats;

static void pts_step_init(PtsStepStats *s) {
    s->pkt_count = 0;
    s->have_step = false;
    s->prev_pts = AV_NOPTS_VALUE;
    s->first_pts = 0;
    s->last_pts = 0;
    s->min_step = INT64_MAX;
    s->max_step = INT64_MIN;
}

static void pts_step_record(PtsStepStats *s, int64_t pts) {
    if (s->pkt_count == 0) {
        s->first_pts = pts;
    } else if (s->prev_pts != AV_NOPTS_VALUE && pts != AV_NOPTS_VALUE) {
        __int128 diff = (__int128)pts - (__int128)s->prev_pts;
        if (diff >= (__int128)INT64_MIN && diff <= (__int128)INT64_MAX) {
            int64_t step = (int64_t)diff;
            if (!s->have_step || step < s->min_step) s->min_step = step;
            if (!s->have_step || step > s->max_step) s->max_step = step;
            s->have_step = true;
        }
    }
    s->prev_pts = pts;
    s->last_pts = pts;
    s->pkt_count++;
}

static void pts_step_finish(const PtsStepStats *s, int64_t *min_out, int64_t *max_out) {
    *min_out = s->have_step ? s->min_step : 0;
    *max_out = s->have_step ? s->max_step : 0;
}

int32_t check_probe_video(
    const uint8_t *path_ptr,
    size_t path_len,
    VideoProbeOut *out,
    uint8_t *codec_name_buf,
    size_t codec_name_cap,
    uint64_t *codec_name_len
) {
    memset(out, 0, sizeof(*out));
    *codec_name_len = 0;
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

    out->width = (uint32_t)dctx->width;
    out->height = (uint32_t)dctx->height;
    out->is_yuv420p = (dctx->pix_fmt == AV_PIX_FMT_YUV420P) ? 1u : 0u;
    out->color_space = (uint32_t)dctx->colorspace;
    out->color_range = (uint32_t)dctx->color_range;
    out->color_primaries = (uint32_t)dctx->color_primaries;
    out->color_trc = (uint32_t)dctx->color_trc;

    AVRational rate = (st->avg_frame_rate.num > 0 && st->avg_frame_rate.den > 0)
                          ? st->avg_frame_rate
                          : st->r_frame_rate;
    out->fps_num = (uint32_t)rate.num;
    out->fps_den = (uint32_t)rate.den;
    out->tb_num = st->time_base.num;
    out->tb_den = st->time_base.den;

    const char *cname = avcodec_get_name(st->codecpar->codec_id);
    if (cname && codec_name_buf && codec_name_cap > 0) {
        size_t clen = strlen(cname);
        size_t n = (clen < codec_name_cap) ? clen : codec_name_cap;
        memcpy(codec_name_buf, cname, n);
        *codec_name_len = (uint64_t)n;
    }

    int64_t dur_ticks = 0;
    bool have_dur = false;
    if (st->duration != AV_NOPTS_VALUE && st->duration > 0) {
        have_dur = ts_to_ticks_checked(st->duration, st->time_base, &dur_ticks);
    }
    if (!have_dur && ictx->duration != AV_NOPTS_VALUE && ictx->duration > 0) {
        have_dur = ts_to_ticks_checked(ictx->duration, (AVRational){1, AV_TIME_BASE}, &dur_ticks);
    }
    out->duration_ticks = have_dur ? dur_ticks : 0;

    // Walk all video packets to inspect exact PTS/DTS and count frames.
    AVPacket *pkt = av_packet_alloc();
    bool all_eq = true;
    PtsStepStats pts_stats;
    pts_step_init(&pts_stats);
    while (pkt && av_read_frame(ictx, pkt) >= 0) {
        if (pkt->stream_index == vidx) {
            if (pkt->pts != pkt->dts) {
                all_eq = false;
            }
            pts_step_record(&pts_stats, pkt->pts);
        }
        av_packet_unref(pkt);
    }
    av_packet_free(&pkt);

    out->frame_count = (st->nb_frames > 0) ? (uint64_t)st->nb_frames : pts_stats.pkt_count;
    out->pts_equals_dts_all = all_eq ? 1u : 0u;
    out->first_pts = pts_stats.first_pts;
    out->last_pts = pts_stats.last_pts;
    pts_step_finish(&pts_stats, &out->min_pts_step, &out->max_pts_step);

    avcodec_free_context(&dctx);
    avformat_close_input(&ictx);
    return 0;
}

typedef struct AudioProbeOut {
    uint32_t sample_rate;
    uint32_t channels;
    uint64_t bit_rate;
    int64_t duration_ticks;
} AudioProbeOut;

int32_t check_probe_audio(
    const uint8_t *path_ptr,
    size_t path_len,
    AudioProbeOut *out,
    uint8_t *codec_name_buf,
    size_t codec_name_cap,
    uint64_t *codec_name_len
) {
    memset(out, 0, sizeof(*out));
    *codec_name_len = 0;
    av_log_set_level(AV_LOG_QUIET);

    char *path = dup_path(path_ptr, path_len);
    if (!path) return -1;

    AVFormatContext *ictx = NULL;
    int opened = media_open(&ictx, path, NULL, 0);
    free(path);
    if (opened < 0) return -2;

    int aidx = av_find_best_stream(ictx, AVMEDIA_TYPE_AUDIO, -1, -1, NULL, 0);
    if (aidx < 0) {
        avformat_close_input(&ictx);
        return -4;
    }

    AVStream *st = ictx->streams[aidx];
    out->sample_rate = (uint32_t)st->codecpar->sample_rate;
    out->channels = (uint32_t)st->codecpar->ch_layout.nb_channels;
    out->bit_rate = (st->codecpar->bit_rate > 0) ? (uint64_t)st->codecpar->bit_rate : 0;
    int64_t dur_ticks = 0;
    bool have_dur = false;
    if (st->duration != AV_NOPTS_VALUE && st->duration > 0) {
        have_dur = ts_to_ticks_checked(st->duration, st->time_base, &dur_ticks);
    }
    if (!have_dur && ictx->duration != AV_NOPTS_VALUE && ictx->duration > 0) {
        have_dur = ts_to_ticks_checked(ictx->duration, (AVRational){1, AV_TIME_BASE}, &dur_ticks);
    }
    out->duration_ticks = have_dur ? dur_ticks : 0;

    const char *cname = avcodec_get_name(st->codecpar->codec_id);
    if (cname && codec_name_buf && codec_name_cap > 0) {
        size_t clen = strlen(cname);
        size_t n = (clen < codec_name_cap) ? clen : codec_name_cap;
        memcpy(codec_name_buf, cname, n);
        *codec_name_len = (uint64_t)n;
    }

    avformat_close_input(&ictx);
    return 0;
}

static void yuv420p_bt709_limited_to_rgba(const AVFrame *f, uint8_t *rgba) {
    int w = f->width;
    int h = f->height;
    for (int row = 0; row < h; row++) {
        const uint8_t *y_row = f->data[0] + row * f->linesize[0];
        const uint8_t *u_row = f->data[1] + (row / 2) * f->linesize[1];
        const uint8_t *v_row = f->data[2] + (row / 2) * f->linesize[2];
        uint8_t *dst = rgba + (size_t)row * (size_t)w * 4;
        for (int col = 0; col < w; col++) {
            float y_raw = (float)y_row[col] / 255.0f;
            float u_raw = (float)u_row[col / 2] / 255.0f;
            float v_raw = (float)v_row[col / 2] / 255.0f;
            float y = (y_raw - 16.0f / 255.0f) * (255.0f / 219.0f);
            float cb = (u_raw - 128.0f / 255.0f) * (255.0f / 224.0f);
            float cr = (v_raw - 128.0f / 255.0f) * (255.0f / 224.0f);

            float r = y + 1.5748f * cr;
            float g = y - 0.18732427f * cb - 0.46812427f * cr;
            float b = y + 1.8556f * cb;

            if (r < 0.0f) r = 0.0f; else if (r > 1.0f) r = 1.0f;
            if (g < 0.0f) g = 0.0f; else if (g > 1.0f) g = 1.0f;
            if (b < 0.0f) b = 0.0f; else if (b > 1.0f) b = 1.0f;

            dst[col * 4 + 0] = (uint8_t)roundf(r * 255.0f);
            dst[col * 4 + 1] = (uint8_t)roundf(g * 255.0f);
            dst[col * 4 + 2] = (uint8_t)roundf(b * 255.0f);
            dst[col * 4 + 3] = 255;
        }
    }
}

int32_t check_decode_frame_at_rgba(
    const uint8_t *path_ptr,
    size_t path_len,
    int64_t target_ticks,
    uint8_t *out_rgba,
    size_t out_cap,
    uint32_t *out_w,
    uint32_t *out_h
) {
    *out_w = 0;
    *out_h = 0;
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
                    bool has_ts = probe_frame_ticks(frame, st->time_base, &fticks);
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
        bool has_ts = probe_frame_ticks(frame, st->time_base, &fticks);
        if (!have_best || (has_ts && fticks <= target_ticks)) {
            av_frame_unref(best);
            have_best = (av_frame_ref(best, frame) == 0);
        }
    }

done:
    int32_t rc = -7;
    if (have_best && best->format == AV_PIX_FMT_YUV420P) {
        size_t need = (size_t)best->width * (size_t)best->height * 4;
        if (need <= out_cap) {
            yuv420p_bt709_limited_to_rgba(best, out_rgba);
            *out_w = (uint32_t)best->width;
            *out_h = (uint32_t)best->height;
            rc = 0;
        } else {
            rc = -8;
        }
    }

    av_frame_free(&best);
    av_frame_free(&frame);
    av_packet_free(&pkt);
    avcodec_free_context(&dctx);
    avformat_close_input(&ictx);
    return rc;
}

int32_t check_decode_audio_pcm_48k_stereo(
    const uint8_t *path_ptr,
    size_t path_len,
    float *out_samples,
    size_t out_cap_floats,
    uint64_t *out_written_floats
) {
    *out_written_floats = 0;
    av_log_set_level(AV_LOG_QUIET);

    char *path = dup_path(path_ptr, path_len);
    if (!path) return -1;

    AVFormatContext *ictx = NULL;
    int opened = media_open(&ictx, path, NULL, 0);
    free(path);
    if (opened < 0) return -2;

    int aidx = av_find_best_stream(ictx, AVMEDIA_TYPE_AUDIO, -1, -1, NULL, 0);
    if (aidx < 0) {
        avformat_close_input(&ictx);
        return -4;
    }
    AVStream *st = ictx->streams[aidx];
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

    AVChannelLayout out_layout;
    av_channel_layout_default(&out_layout, 2);
    SwrContext *swr = NULL;
    if (swr_alloc_set_opts2(
            &swr,
            &out_layout, AV_SAMPLE_FMT_FLT, 48000,
            &dctx->ch_layout, dctx->sample_fmt, dctx->sample_rate,
            0, NULL) < 0 || swr_init(swr) < 0) {
        av_channel_layout_uninit(&out_layout);
        swr_free(&swr);
        avcodec_free_context(&dctx);
        avformat_close_input(&ictx);
        return -7;
    }
    av_channel_layout_uninit(&out_layout);

    AVPacket *pkt = av_packet_alloc();
    AVFrame *frame = av_frame_alloc();
    size_t written = 0;

    for (int phase = 0; phase < 2; phase++) {
        for (;;) {
            if (phase == 0) {
                if (av_read_frame(ictx, pkt) < 0) break;
                if (pkt->stream_index != aidx) {
                    av_packet_unref(pkt);
                    continue;
                }
                avcodec_send_packet(dctx, pkt);
                av_packet_unref(pkt);
            } else {
                avcodec_send_packet(dctx, NULL);
            }

            while (avcodec_receive_frame(dctx, frame) >= 0) {
                size_t rem_frames = (out_cap_floats - written) / 2;
                if (rem_frames == 0) break;
                uint8_t *dst_planes[1] = { (uint8_t *)(out_samples + written) };
                int conv = swr_convert(
                    swr, dst_planes, (int)rem_frames,
                    (const uint8_t **)frame->extended_data, frame->nb_samples
                );
                if (conv > 0) {
                    written += (size_t)conv * 2;
                }
            }
            if (phase == 1) break;
        }
    }

    // Drain resampler delay.
    size_t rem_frames = (out_cap_floats - written) / 2;
    if (rem_frames > 0) {
        uint8_t *dst_planes[1] = { (uint8_t *)(out_samples + written) };
        int conv = swr_convert(swr, dst_planes, (int)rem_frames, NULL, 0);
        if (conv > 0) {
            written += (size_t)conv * 2;
        }
    }

    *out_written_floats = (uint64_t)written;
    av_frame_free(&frame);
    av_packet_free(&pkt);
    swr_free(&swr);
    avcodec_free_context(&dctx);
    avformat_close_input(&ictx);
    return 0;
}

int32_t check_symlink(const uint8_t *target_ptr, size_t target_len, const uint8_t *link_ptr, size_t link_len) {
    char *t = dup_path(target_ptr, target_len);
    char *l = dup_path(link_ptr, link_len);
    if (!t || !l) {
        free(t);
        free(l);
        return -1;
    }
    int rc = symlink(t, l);
    free(t);
    free(l);
    return (rc == 0) ? 0 : -errno;
}

int32_t check_rename(const uint8_t *old_ptr, size_t old_len, const uint8_t *new_ptr, size_t new_len) {
    char *o = dup_path(old_ptr, old_len);
    char *n = dup_path(new_ptr, new_len);
    if (!o || !n) {
        free(o);
        free(n);
        return -1;
    }
    int rc = rename(o, n);
    free(o);
    free(n);
    return (rc == 0) ? 0 : -errno;
}

uint32_t check_getpid(void) {
    return (uint32_t)getpid();
}

int64_t check_vmrss_kb(void) {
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

double check_sin(double x) { return sin(x); }
double check_sqrt(double x) { return sqrt(x); }
double check_log10(double x) { return log10(x); }

