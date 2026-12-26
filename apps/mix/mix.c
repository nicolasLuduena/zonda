// C23 FFmpeg audio probing and windowed 48 kHz interleaved stereo f32 decoding/resampling
// for `mix`, ported from `crates/zonda-media/src/audio.rs`.
#define _GNU_SOURCE

#include <errno.h>
#include <limits.h>
#include <math.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdckdint.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>

#include <libavcodec/avcodec.h>
#include <libavformat/avformat.h>
#include <libavutil/channel_layout.h>
#include <libavutil/error.h>
#include <libavutil/frame.h>
#include <libavutil/log.h>
#include <libavutil/rational.h>
#include <libavutil/samplefmt.h>
#include <libswresample/swresample.h>

#include "../media_open/media_open.h"

enum MixStatus {
    MIX_OK = 0,
    MIX_ERR_OPEN_FAILED = 1,
    MIX_ERR_NO_AUDIO_STREAM = 2,
    MIX_ERR_DECODE_FAILED = 3,
    MIX_ERR_ENCODE_FAILED = 4,
    MIX_ERR_UNSUPPORTED_FORMAT = 5,
    MIX_ERR_PATH_TRAVERSAL = 6,
    MIX_ERR_TIME_OVERFLOW = 7,
    MIX_ERR_TIME_ZERO_DENOM = 8,
    MIX_ERR_IO = 9,
    MIX_ERR_FFMPEG_INIT = 10,
};

enum MixProbeField {
    MIX_PF_SAMPLE_RATE = 0,
    MIX_PF_CHANNELS = 1,
    MIX_PF_BIT_RATE = 2,
    MIX_PF_TB_NUM = 3,
    MIX_PF_TB_DEN = 4,
    MIX_PF_STREAM_DURATION = 5,
    MIX_PF_CONTAINER_DURATION = 6,
    MIX_PF_PACKET_SPAN = 7,
    MIX_PF_COUNT = 8,
};

static const uint32_t MIX_TARGET_SAMPLE_RATE = 48000U;
static const uint16_t MIX_TARGET_CHANNELS = 2U;
static const uint64_t MIX_MAX_AUDIO_SAMPLES = 48000ULL * 600ULL;
static const uint64_t MIX_MAX_PROBE_PACKETS = 1000000ULL;
static const int MIX_MAX_CONSECUTIVE_INVALID_READS = 64;
static const size_t MIX_MAX_RESAMPLER_FLUSH_ITERS = 64U;
static const int64_t MIX_SEEK_PREROLL_MS = 100LL;
static const int64_t MIX_DECODE_STOP_MARGIN_FRAMES = 64LL;
static const int64_t MIX_TICKS_PER_SECOND = 705600000LL;

static atomic_bool g_mix_ffmpeg_inited = false;

static void ensure_ffmpeg_init(void) {
    bool expected = false;
    if (atomic_compare_exchange_strong(&g_mix_ffmpeg_inited, &expected, true)) {
        av_log_set_level(AV_LOG_QUIET);
    }
}

static void set_err(char *buf, size_t cap, const char *msg) {
    if (!buf || cap == 0) return;
    if (!msg) {
        buf[0] = '\0';
        return;
    }
    size_t n = strlen(msg);
    if (n >= cap) n = cap - 1;
    memcpy(buf, msg, n);
    buf[n] = '\0';
}

static void format_av_err(int errnum, char *buf, size_t cap) {
    if (!buf || cap == 0) return;
    char tmp[AV_ERROR_MAX_STRING_SIZE];
    if (av_strerror(errnum, tmp, sizeof(tmp)) == 0) {
        set_err(buf, cap, tmp);
    } else {
        snprintf(buf, cap, "FFmpeg error %d", errnum);
    }
}

static bool has_forbidden_path_bytes_or_parent(const uint8_t *p, size_t len) {
    if (!p || len == 0) return true;
    size_t seg_len = 0;
    bool seg_all_dots = true;
    for (size_t i = 0; i < len; i++) {
        uint8_t b = p[i];
        if (b == '/' || b == '\\') {
            if (seg_len == 2 && seg_all_dots) return true;
            seg_len = 0;
            seg_all_dots = true;
        } else {
            if (b == 0) return true;
            if (seg_len < 3) seg_len++;
            if (b != '.') seg_all_dots = false;
        }
    }
    if (seg_len == 2 && seg_all_dots) return true;
    return false;
}

static char *dup_path_slice(const uint8_t *p, size_t len) {
    if (!p || len == 0 || len == SIZE_MAX) return NULL;
    char *s = (char *)malloc(len + 1);
    if (!s) return NULL;
    memcpy(s, p, len);
    s[len] = '\0';
    return s;
}

static int64_t sat_add_i64(int64_t a, int64_t b) {
    int64_t res;
    if (ckd_add(&res, a, b)) {
        return (b >= 0) ? INT64_MAX : INT64_MIN;
    }
    return res;
}

static int64_t sat_sub_i64(int64_t a, int64_t b) {
    int64_t res;
    if (ckd_sub(&res, a, b)) {
        return (b < 0) ? INT64_MAX : INT64_MIN;
    }
    return res;
}

static uint64_t u64_abs_i64(int64_t v) {
    if (v >= 0) return (uint64_t)v;
    return (uint64_t)(-(v + 1)) + 1ULL;
}

static bool signed_from_u128(unsigned __int128 mag, bool neg, int64_t *out) {
    const unsigned __int128 max_pos = (unsigned __int128)INT64_MAX;
    const unsigned __int128 max_neg = (unsigned __int128)INT64_MAX + 1U;
    if (neg) {
        if (mag > max_neg) return false;
        if (mag == max_neg) {
            *out = INT64_MIN;
        } else {
            *out = -(int64_t)mag;
        }
        return true;
    }
    if (mag > max_pos) return false;
    *out = (int64_t)mag;
    return true;
}

// Exact match for `zonda_time::Ticks::from_time_base(pts, num, den)` (half rounds away from zero).
static int ticks_from_time_base(int64_t pts, int64_t num, int64_t den, int64_t *out_ticks) {
    if (num <= 0 || den <= 0) return MIX_ERR_TIME_ZERO_DENOM;
    bool neg = pts < 0;
    unsigned __int128 divisor = (unsigned __int128)u64_abs_i64(den);
    unsigned __int128 units = (unsigned __int128)u64_abs_i64(pts) * (unsigned __int128)u64_abs_i64(num);
    unsigned __int128 whole = units / divisor;
    unsigned __int128 part = units % divisor;
    unsigned __int128 scaled_part = part * (unsigned __int128)MIX_TICKS_PER_SECOND;
    unsigned __int128 extra = scaled_part / divisor;
    unsigned __int128 rest = scaled_part % divisor;
    bool round_up = rest >= (divisor - divisor / 2U);

    if (whole > (((unsigned __int128)INT64_MAX + 1U) / (unsigned __int128)MIX_TICKS_PER_SECOND) + 1U) {
        return MIX_ERR_TIME_OVERFLOW;
    }
    unsigned __int128 mag = whole * (unsigned __int128)MIX_TICKS_PER_SECOND + extra + (round_up ? 1U : 0U);
    if (!signed_from_u128(mag, neg, out_ticks)) {
        return MIX_ERR_TIME_OVERFLOW;
    }
    return MIX_OK;
}

// Exact match for `zonda_time::Ticks::to_time_base(ticks, num, den)` (floor division).
static int ticks_to_time_base(int64_t ticks, int64_t num, int64_t den, int64_t *out_ts) {
    if (num == 0 || den == 0) return MIX_ERR_TIME_ZERO_DENOM;
    bool neg = ((ticks < 0) != (den < 0)) != (num < 0);
    unsigned __int128 units = (unsigned __int128)u64_abs_i64(ticks) * (unsigned __int128)u64_abs_i64(den);
    unsigned __int128 tps = (unsigned __int128)MIX_TICKS_PER_SECOND;
    unsigned __int128 num_abs = (unsigned __int128)u64_abs_i64(num);
    unsigned __int128 q1 = units / tps;
    unsigned __int128 r1 = units % tps;
    unsigned __int128 whole = q1 / num_abs;
    unsigned __int128 r2 = q1 % num_abs;
    bool exact = (r1 == 0U && r2 == 0U);
    unsigned __int128 mag = (neg && !exact) ? (whole + 1U) : whole;
    if (!signed_from_u128(mag, neg, out_ts)) {
        return MIX_ERR_TIME_OVERFLOW;
    }
    return MIX_OK;
}

// Exact match for `sample_to_ticks(sample_index, sample_rate)`.
static int sample_to_ticks_c(uint64_t sample_index, uint32_t sample_rate, int64_t *out_ticks) {
    if (sample_rate == 0) return MIX_ERR_TIME_ZERO_DENOM;
    unsigned __int128 num = (unsigned __int128)sample_index * (unsigned __int128)MIX_TICKS_PER_SECOND;
    unsigned __int128 den = (unsigned __int128)sample_rate;
    unsigned __int128 ticks = (num + (den / 2U)) / den;
    if (ticks > (unsigned __int128)INT64_MAX) return MIX_ERR_TIME_OVERFLOW;
    *out_ticks = (int64_t)ticks;
    return MIX_OK;
}

// Exact match for `ticks_to_sample_signed_floor(ticks, sample_rate)`.
static int ticks_to_sample_signed_floor_c(int64_t ticks, uint32_t sample_rate, int64_t *out_sample) {
    if (sample_rate == 0) return MIX_ERR_TIME_ZERO_DENOM;
    bool neg = ticks < 0;
    unsigned __int128 num = (unsigned __int128)u64_abs_i64(ticks) * (unsigned __int128)sample_rate;
    unsigned __int128 den = (unsigned __int128)MIX_TICKS_PER_SECOND;
    unsigned __int128 q = num / den;
    unsigned __int128 r = num % den;
    unsigned __int128 mag = (neg && r != 0U) ? (q + 1U) : q;
    if (!signed_from_u128(mag, neg, out_sample)) {
        return MIX_ERR_TIME_OVERFLOW;
    }
    return MIX_OK;
}

static int extract_stream_start_ticks(
    const AVFormatContext *ictx,
    const AVStream *stream,
    int64_t *out_ticks
) {
    if (stream->start_time > 0 && stream->start_time != AV_NOPTS_VALUE
        && stream->time_base.num > 0 && stream->time_base.den > 0)
    {
        return ticks_from_time_base(
            stream->start_time,
            (int64_t)stream->time_base.num,
            (int64_t)stream->time_base.den,
            out_ticks
        );
    }
    if (ictx->start_time > 0 && ictx->start_time != AV_NOPTS_VALUE) {
        return ticks_from_time_base(
            ictx->start_time,
            1LL,
            (int64_t)AV_TIME_BASE,
            out_ticks
        );
    }
    *out_ticks = 0;
    return MIX_OK;
}

// ============================================================================
// Audio probing (`probe_audio`)
// ============================================================================

int32_t mix_probe_audio(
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
    if (out_fields && out_fields_len >= MIX_PF_COUNT) {
        memset(out_fields, 0, MIX_PF_COUNT * sizeof(int64_t));
    } else {
        set_err((char *)err_buf, err_cap, "probe_audio output buffer too small");
        return MIX_ERR_OPEN_FAILED;
    }

    if (has_forbidden_path_bytes_or_parent(path_ptr, path_len)) {
        set_err((char *)err_buf, err_cap, "path traversal rejected");
        return MIX_ERR_PATH_TRAVERSAL;
    }
    ensure_ffmpeg_init();

    char *path = dup_path_slice(path_ptr, path_len);
    if (!path) {
        set_err((char *)err_buf, err_cap, "out of memory duplicating path");
        return MIX_ERR_OPEN_FAILED;
    }

    struct stat st;
    if (stat(path, &st) != 0) {
        if (out_errno) *out_errno = errno;
        set_err((char *)err_buf, err_cap, strerror(errno));
        free(path);
        return MIX_ERR_IO;
    }
    if (!S_ISREG(st.st_mode) || st.st_size == 0) {
        set_err((char *)err_buf, err_cap, "expected a non-empty regular audio media file");
        free(path);
        return MIX_ERR_OPEN_FAILED;
    }

    AVFormatContext *ictx = NULL;
    int av_rc = media_open(&ictx, path, (char *)err_buf, err_cap);
    if (av_rc < 0) {
        free(path);
        return MIX_ERR_OPEN_FAILED;
    }

    int aidx = av_find_best_stream(ictx, AVMEDIA_TYPE_AUDIO, -1, -1, NULL, 0);
    if (aidx < 0) {
        set_err((char *)err_buf, err_cap, path);
        avformat_close_input(&ictx);
        free(path);
        return MIX_ERR_NO_AUDIO_STREAM;
    }

    AVStream *stream = ictx->streams[aidx];
    const AVCodec *codec = avcodec_find_decoder(stream->codecpar->codec_id);
    if (!codec) {
        set_err((char *)err_buf, err_cap, "decoder not found for audio stream");
        avformat_close_input(&ictx);
        free(path);
        return MIX_ERR_OPEN_FAILED;
    }
    AVCodecContext *dec = avcodec_alloc_context3(codec);
    if (!dec) {
        set_err((char *)err_buf, err_cap, "failed to allocate audio decoder context");
        avformat_close_input(&ictx);
        free(path);
        return MIX_ERR_OPEN_FAILED;
    }
    av_rc = avcodec_parameters_to_context(dec, stream->codecpar);
    if (av_rc < 0) {
        format_av_err(av_rc, (char *)err_buf, err_cap);
        avcodec_free_context(&dec);
        avformat_close_input(&ictx);
        free(path);
        return MIX_ERR_OPEN_FAILED;
    }
    av_rc = avcodec_open2(dec, codec, NULL);
    if (av_rc < 0) {
        format_av_err(av_rc, (char *)err_buf, err_cap);
        avcodec_free_context(&dec);
        avformat_close_input(&ictx);
        free(path);
        return MIX_ERR_OPEN_FAILED;
    }

    int sample_rate = dec->sample_rate;
    int channels = dec->ch_layout.nb_channels;
    if (sample_rate <= 0 || channels <= 0) {
        set_err((char *)err_buf, err_cap, "audio stream has zero sample rate or channel count");
        avcodec_free_context(&dec);
        avformat_close_input(&ictx);
        free(path);
        return MIX_ERR_UNSUPPORTED_FORMAT;
    }

    out_fields[MIX_PF_SAMPLE_RATE] = sample_rate;
    out_fields[MIX_PF_CHANNELS] = channels;
    out_fields[MIX_PF_BIT_RATE] = (dec->bit_rate > 0) ? dec->bit_rate : 0;
    out_fields[MIX_PF_TB_NUM] = stream->time_base.num;
    out_fields[MIX_PF_TB_DEN] = stream->time_base.den;
    out_fields[MIX_PF_STREAM_DURATION] =
        (stream->duration > 0 && stream->duration != AV_NOPTS_VALUE) ? stream->duration : 0;
    out_fields[MIX_PF_CONTAINER_DURATION] =
        (ictx->duration > 0 && ictx->duration != AV_NOPTS_VALUE) ? ictx->duration : 0;

    const char *cname = avcodec_get_name(dec->codec_id);
    if (cname && codec_buf && codec_cap > 0) {
        size_t clen = strlen(cname);
        if (clen > codec_cap) clen = codec_cap;
        memcpy(codec_buf, cname, clen);
        if (out_codec_len) *out_codec_len = (uint64_t)clen;
    }

    bool has_header_dur =
        (out_fields[MIX_PF_STREAM_DURATION] > 0 && stream->time_base.num > 0 && stream->time_base.den > 0)
        || (out_fields[MIX_PF_CONTAINER_DURATION] > 0);
    if (!has_header_dur && stream->time_base.num > 0 && stream->time_base.den > 0) {
        AVPacket *pkt = av_packet_alloc();
        if (pkt) {
            int64_t total_dur = 0;
            bool has_pts = false;
            int64_t min_pts = 0;
            int64_t max_end = 0;
            uint64_t scanned = 0;
            int bad_reads = 0;
            for (;;) {
                int r = av_read_frame(ictx, pkt);
                if (r == AVERROR_INVALIDDATA) {
                    if (++bad_reads >= MIX_MAX_CONSECUTIVE_INVALID_READS) {
                        break;
                    }
                    continue;
                }
                if (r < 0) {
                    break;
                }
                bad_reads = 0;
                scanned++;
                if (scanned > MIX_MAX_PROBE_PACKETS) {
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
            out_fields[MIX_PF_PACKET_SPAN] = (span > 0) ? span : 0;
        }
    }

    avcodec_free_context(&dec);
    avformat_close_input(&ictx);
    free(path);
    return MIX_OK;
}

// ============================================================================
// Windowed 48 kHz stereo f32 decode & resample
// ============================================================================

typedef struct {
    float *data;
    size_t len;
    size_t cap;
} MixPcmBuf;

static void mix_buf_free_contents(MixPcmBuf *b) {
    if (!b) return;
    free(b->data);
    b->data = NULL;
    b->len = 0;
    b->cap = 0;
}

static bool mix_buf_reserve(MixPcmBuf *b, size_t needed) {
    if (needed <= b->cap) return true;
    size_t new_cap = (b->cap == 0) ? 4096U : b->cap;
    while (new_cap < needed) {
        if (new_cap > SIZE_MAX / 2U) {
            new_cap = needed;
            break;
        }
        new_cap *= 2U;
    }
    if (new_cap > SIZE_MAX / sizeof(float)) return false;
    float *p = (float *)realloc(b->data, new_cap * sizeof(float));
    if (!p) return false;
    b->data = p;
    b->cap = new_cap;
    return true;
}

static inline float sanitize_sample_f32(float s) {
    if (!isfinite(s)) return 0.0f;
    if (s < -1.0f) return -1.0f;
    if (s > 1.0f) return 1.0f;
    return s;
}

typedef struct {
    SwrContext *swr;
    enum AVSampleFormat in_fmt;
    AVChannelLayout in_layout;
    int in_rate;
    bool initialized;
    float *scratch;
    size_t scratch_frames;
} MixResampler;

static void mix_resampler_free(MixResampler *r) {
    if (r->swr) {
        swr_free(&r->swr);
    }
    av_channel_layout_uninit(&r->in_layout);
    free(r->scratch);
    r->scratch = NULL;
    r->scratch_frames = 0;
    r->initialized = false;
}

static bool mix_resampler_ensure_scratch(MixResampler *r, size_t frames) {
    if (frames <= r->scratch_frames && r->scratch != NULL) return true;
    if (frames > SIZE_MAX / (sizeof(float) * 2U)) return false;
    float *p = (float *)realloc(r->scratch, frames * 2U * sizeof(float));
    if (!p) return false;
    r->scratch = p;
    r->scratch_frames = frames;
    return true;
}

static int append_windowed_packed_stereo_f32(
    const float *samples,
    int sample_frames,
    uint64_t window_start,
    bool has_window_end,
    uint64_t window_end,
    int64_t *cursor_48k,
    size_t max_interleaved_samples,
    MixPcmBuf *out,
    char *err_buf,
    size_t err_cap
) {
    if (sample_frames <= 0) return MIX_OK;

    int64_t block_start = *cursor_48k;
    int64_t block_end;
    if (ckd_add(&block_end, block_start, (int64_t)sample_frames)) {
        set_err(err_buf, err_cap, "audio frame cursor overflow");
        return MIX_ERR_TIME_OVERFLOW;
    }
    *cursor_48k = block_end;

    if (window_start > (uint64_t)INT64_MAX) {
        set_err(err_buf, err_cap, "audio window_start overflow");
        return MIX_ERR_TIME_OVERFLOW;
    }
    int64_t win_start_i64 = (int64_t)window_start;
    int64_t ov_start = (block_start > win_start_i64) ? block_start : win_start_i64;
    int64_t ov_end = block_end;
    if (has_window_end) {
        if (window_end > (uint64_t)INT64_MAX) {
            set_err(err_buf, err_cap, "audio window_end overflow");
            return MIX_ERR_TIME_OVERFLOW;
        }
        int64_t win_end_i64 = (int64_t)window_end;
        if (win_end_i64 < ov_end) ov_end = win_end_i64;
    }
    if (ov_end <= ov_start) return MIX_OK;

    uint64_t src_frame_offset = (uint64_t)(ov_start - block_start);
    uint64_t copy_frames = (uint64_t)(ov_end - ov_start);
    uint64_t dst_frame_offset = (uint64_t)(ov_start - win_start_i64);

    if (src_frame_offset > (uint64_t)sample_frames || copy_frames > (uint64_t)sample_frames - src_frame_offset) {
        set_err(err_buf, err_cap, "resampled audio frame plane shorter than expected sample count");
        return MIX_ERR_DECODE_FAILED;
    }

    size_t src_start = (size_t)src_frame_offset * 2U;
    size_t copy_samples = (size_t)copy_frames * 2U;
    if (dst_frame_offset > (uint64_t)(SIZE_MAX / 2U)) {
        set_err(err_buf, err_cap, "decoded audio offset overflow");
        return MIX_ERR_DECODE_FAILED;
    }
    size_t dst_start = (size_t)dst_frame_offset * 2U;
    size_t needed_out;
    if (ckd_add(&needed_out, dst_start, copy_samples) || needed_out > max_interleaved_samples) {
        snprintf(
            err_buf,
            err_cap,
            "decoded audio exceeds maximum supported buffer limit (%llu frames)",
            (unsigned long long)MIX_MAX_AUDIO_SAMPLES
        );
        return MIX_ERR_DECODE_FAILED;
    }

    if (!mix_buf_reserve(out, needed_out)) {
        set_err(err_buf, err_cap, "out of memory allocating decoded PCM buffer");
        return MIX_ERR_DECODE_FAILED;
    }
    if (out->len < dst_start) {
        memset(out->data + out->len, 0, (dst_start - out->len) * sizeof(float));
        out->len = dst_start;
    }
    for (size_t i = 0; i < copy_samples; i++) {
        out->data[dst_start + i] = sanitize_sample_f32(samples[src_start + i]);
    }
    if (needed_out > out->len) {
        out->len = needed_out;
    }
    return MIX_OK;
}

static int flush_resampler_tail(
    MixResampler *res,
    uint64_t window_start,
    bool has_window_end,
    uint64_t window_end,
    int64_t *cursor_48k,
    size_t max_interleaved_samples,
    MixPcmBuf *out,
    char *err_buf,
    size_t err_cap
) {
    if (!res->initialized || !res->swr) return MIX_OK;
    const size_t flush_frames = 4096U;
    if (!mix_resampler_ensure_scratch(res, flush_frames)) {
        set_err(err_buf, err_cap, "out of memory allocating resampler flush buffer");
        return MIX_ERR_DECODE_FAILED;
    }
    for (size_t iter = 0; iter < MIX_MAX_RESAMPLER_FLUSH_ITERS; iter++) {
        uint8_t *out_planes[1] = { (uint8_t *)res->scratch };
        int produced = swr_convert(res->swr, out_planes, (int)flush_frames, NULL, 0);
        if (produced < 0) {
            break;
        }
        if (produced > 0) {
            int rc = append_windowed_packed_stereo_f32(
                res->scratch,
                produced,
                window_start,
                has_window_end,
                window_end,
                cursor_48k,
                max_interleaved_samples,
                out,
                err_buf,
                err_cap
            );
            if (rc != MIX_OK) return rc;
        }
        int64_t delay = swr_get_delay(res->swr, res->in_rate > 0 ? res->in_rate : (int)MIX_TARGET_SAMPLE_RATE);
        if (delay <= 0 || produced == 0) {
            break;
        }
    }
    return MIX_OK;
}

enum DrainResult {
    DRAIN_OK = 0,
    DRAIN_NEED_FALLBACK = 1,
    DRAIN_ERROR = 2,
};

static enum DrainResult drain_decoded_audio_frames(
    AVCodecContext *dec,
    AVFrame *decoded,
    MixResampler *res,
    int fallback_channels,
    int fallback_rate,
    AVRational time_base,
    int64_t stream_start_ticks,
    uint64_t window_start,
    bool has_window_end,
    uint64_t window_end,
    bool seeked,
    bool *has_cursor,
    int64_t *cursor_48k,
    size_t max_interleaved_samples,
    MixPcmBuf *out,
    bool *out_decoded_any,
    int *out_err_code,
    char *err_buf,
    size_t err_cap
) {
    *out_decoded_any = false;
    for (;;) {
        int r = avcodec_receive_frame(dec, decoded);
        if (r == AVERROR(EAGAIN) || r == AVERROR_EOF) {
            return DRAIN_OK;
        }
        if (r < 0) {
            // `ffmpeg-next` stops the `while decoder.receive_frame(decoded).is_ok()` loop on any error.
            return DRAIN_OK;
        }

        int in_samples = decoded->nb_samples;
        if (in_samples <= 0) {
            av_frame_unref(decoded);
            continue;
        }
        *out_decoded_any = true;

        if (!*has_cursor) {
            int64_t raw_pts = (decoded->best_effort_timestamp != AV_NOPTS_VALUE)
                ? decoded->best_effort_timestamp
                : decoded->pts;
            if (raw_pts != AV_NOPTS_VALUE) {
                if (time_base.num <= 0 || time_base.den <= 0) {
                    if (seeked) {
                        av_frame_unref(decoded);
                        return DRAIN_NEED_FALLBACK;
                    }
                    *cursor_48k = 0;
                    *has_cursor = true;
                } else {
                    int64_t abs_ticks = 0;
                    int trc = ticks_from_time_base(
                        raw_pts,
                        (int64_t)time_base.num,
                        (int64_t)time_base.den,
                        &abs_ticks
                    );
                    if (trc != MIX_OK) {
                        av_frame_unref(decoded);
                        *out_err_code = trc;
                        set_err(err_buf, err_cap, "audio frame timestamp conversion overflow");
                        return DRAIN_ERROR;
                    }
                    int64_t rel_ticks = 0;
                    if (ckd_sub(&rel_ticks, abs_ticks, stream_start_ticks)) {
                        av_frame_unref(decoded);
                        *out_err_code = MIX_ERR_TIME_OVERFLOW;
                        set_err(err_buf, err_cap, "audio relative timestamp overflow");
                        return DRAIN_ERROR;
                    }
                    int64_t frame_pos = 0;
                    trc = ticks_to_sample_signed_floor_c(rel_ticks, MIX_TARGET_SAMPLE_RATE, &frame_pos);
                    if (trc != MIX_OK) {
                        av_frame_unref(decoded);
                        *out_err_code = trc;
                        set_err(err_buf, err_cap, "audio frame position conversion overflow");
                        return DRAIN_ERROR;
                    }
                    if (window_start > (uint64_t)INT64_MAX) {
                        av_frame_unref(decoded);
                        *out_err_code = MIX_ERR_TIME_OVERFLOW;
                        set_err(err_buf, err_cap, "window_start overflow");
                        return DRAIN_ERROR;
                    }
                    if (seeked && frame_pos > (int64_t)window_start) {
                        av_frame_unref(decoded);
                        return DRAIN_NEED_FALLBACK;
                    }
                    *cursor_48k = frame_pos;
                    *has_cursor = true;
                }
            } else {
                if (seeked) {
                    av_frame_unref(decoded);
                    return DRAIN_NEED_FALLBACK;
                }
                *cursor_48k = 0;
                *has_cursor = true;
            }
        }

        int frame_channels = decoded->ch_layout.nb_channels > 0 ? decoded->ch_layout.nb_channels : fallback_channels;
        if (decoded->ch_layout.nb_channels <= 0 || decoded->ch_layout.order == AV_CHANNEL_ORDER_UNSPEC) {
            av_channel_layout_uninit(&decoded->ch_layout);
            av_channel_layout_default(&decoded->ch_layout, frame_channels);
        }
        int frame_rate = decoded->sample_rate > 0 ? decoded->sample_rate : fallback_rate;
        decoded->sample_rate = frame_rate;
        enum AVSampleFormat frame_fmt = (enum AVSampleFormat)decoded->format;

        bool needs_new = !res->initialized
            || res->in_fmt != frame_fmt
            || res->in_rate != frame_rate
            || av_channel_layout_compare(&res->in_layout, &decoded->ch_layout) != 0;

        if (needs_new) {
            if (res->initialized && res->swr) {
                int frc = flush_resampler_tail(
                    res,
                    window_start,
                    has_window_end,
                    window_end,
                    cursor_48k,
                    max_interleaved_samples,
                    out,
                    err_buf,
                    err_cap
                );
                if (frc != MIX_OK) {
                    av_frame_unref(decoded);
                    *out_err_code = frc;
                    return DRAIN_ERROR;
                }
            }
            if (res->swr) swr_free(&res->swr);
            av_channel_layout_uninit(&res->in_layout);
            res->initialized = false;

            AVChannelLayout out_layout = AV_CHANNEL_LAYOUT_STEREO;
            int sret = swr_alloc_set_opts2(
                &res->swr,
                &out_layout,
                AV_SAMPLE_FMT_FLT,
                (int)MIX_TARGET_SAMPLE_RATE,
                &decoded->ch_layout,
                frame_fmt,
                frame_rate,
                0,
                NULL
            );
            if (sret < 0 || !res->swr) {
                av_frame_unref(decoded);
                format_av_err(sret, err_buf, err_cap);
                *out_err_code = MIX_ERR_DECODE_FAILED;
                return DRAIN_ERROR;
            }
            sret = swr_init(res->swr);
            if (sret < 0) {
                swr_free(&res->swr);
                av_frame_unref(decoded);
                format_av_err(sret, err_buf, err_cap);
                *out_err_code = MIX_ERR_DECODE_FAILED;
                return DRAIN_ERROR;
            }
            if (av_channel_layout_copy(&res->in_layout, &decoded->ch_layout) < 0) {
                swr_free(&res->swr);
                av_frame_unref(decoded);
                set_err(err_buf, err_cap, "failed to copy audio channel layout");
                *out_err_code = MIX_ERR_DECODE_FAILED;
                return DRAIN_ERROR;
            }
            res->in_fmt = frame_fmt;
            res->in_rate = frame_rate;
            res->initialized = true;
        }

        int64_t delay_in_i64 = swr_get_delay(res->swr, frame_rate > 0 ? frame_rate : 1);
        uint64_t delay_in = (delay_in_i64 > 0) ? (uint64_t)delay_in_i64 : 0ULL;
        uint64_t total_in = (uint64_t)in_samples + delay_in;
        uint64_t rate_denom = (frame_rate > 0) ? (uint64_t)frame_rate : 1ULL;
        uint64_t est_out = (total_in * (uint64_t)MIX_TARGET_SAMPLE_RATE + rate_denom) / rate_denom;
        uint64_t alloc_frames_u64 = est_out + 64ULL;
        if (alloc_frames_u64 < 64ULL) alloc_frames_u64 = 64ULL;
        if (alloc_frames_u64 > (uint64_t)INT_MAX) {
            av_frame_unref(decoded);
            set_err(err_buf, err_cap, "resampled frame allocation overflow");
            *out_err_code = MIX_ERR_DECODE_FAILED;
            return DRAIN_ERROR;
        }

        if (!mix_resampler_ensure_scratch(res, (size_t)alloc_frames_u64)) {
            av_frame_unref(decoded);
            set_err(err_buf, err_cap, "out of memory allocating resampled audio buffer");
            *out_err_code = MIX_ERR_DECODE_FAILED;
            return DRAIN_ERROR;
        }

        uint8_t *out_planes[1] = { (uint8_t *)res->scratch };
        int produced = swr_convert(
            res->swr,
            out_planes,
            (int)alloc_frames_u64,
            (const uint8_t **)decoded->extended_data,
            in_samples
        );
        av_frame_unref(decoded);
        if (produced < 0) {
            format_av_err(produced, err_buf, err_cap);
            *out_err_code = MIX_ERR_DECODE_FAILED;
            return DRAIN_ERROR;
        }

        int arc = append_windowed_packed_stereo_f32(
            res->scratch,
            produced,
            window_start,
            has_window_end,
            window_end,
            cursor_48k,
            max_interleaved_samples,
            out,
            err_buf,
            err_cap
        );
        if (arc != MIX_OK) {
            *out_err_code = arc;
            return DRAIN_ERROR;
        }
    }
}

enum PassResult {
    PASS_COMPLETED = 0,
    PASS_NEED_FALLBACK = 1,
    PASS_ERROR = 2,
};

static enum PassResult run_audio_decode_window_pass(
    AVFormatContext *ictx,
    int audio_stream_idx,
    AVRational time_base,
    int64_t stream_start_ticks,
    AVCodecContext *dec,
    int src_channels,
    int src_rate,
    uint64_t window_start,
    bool has_window_end,
    uint64_t window_end,
    bool seeked,
    MixPcmBuf *out,
    int *out_err_code,
    char *err_buf,
    size_t err_cap
) {
    mix_buf_free_contents(out);
    uint64_t max_window_frames = has_window_end
        ? ((window_end > window_start) ? (window_end - window_start) : 0ULL)
        : MIX_MAX_AUDIO_SAMPLES;
    if (max_window_frames > MIX_MAX_AUDIO_SAMPLES) {
        max_window_frames = MIX_MAX_AUDIO_SAMPLES;
    }
    size_t max_interleaved_samples = (size_t)max_window_frames * (size_t)MIX_TARGET_CHANNELS;

    AVPacket *pkt = av_packet_alloc();
    AVFrame *decoded = av_frame_alloc();
    if (!pkt || !decoded) {
        if (pkt) av_packet_free(&pkt);
        if (decoded) av_frame_free(&decoded);
        set_err(err_buf, err_cap, "failed to allocate FFmpeg packet/frame");
        *out_err_code = MIX_ERR_DECODE_FAILED;
        return PASS_ERROR;
    }

    MixResampler res = {0};
    bool decoded_any_frame = false;
    bool saw_packet_error = false;
    bool has_cursor = !seeked;
    int64_t cursor_48k = 0;
    bool has_stop_at = false;
    int64_t stop_at_48k = 0;
    if (has_window_end && window_end <= (uint64_t)INT64_MAX) {
        has_stop_at = true;
        stop_at_48k = sat_add_i64((int64_t)window_end, MIX_DECODE_STOP_MARGIN_FRAMES);
    }
    bool reached_window_end = false;
    int bad_reads = 0;

    for (;;) {
        int r = av_read_frame(ictx, pkt);
        if (r == AVERROR_INVALIDDATA) {
            saw_packet_error = true;
            if (++bad_reads >= MIX_MAX_CONSECUTIVE_INVALID_READS) {
                break;
            }
            continue;
        }
        if (r < 0) {
            break;
        }
        bad_reads = 0;
        if (pkt->stream_index != audio_stream_idx) {
            av_packet_unref(pkt);
            continue;
        }
        int sret = avcodec_send_packet(dec, pkt);
        av_packet_unref(pkt);
        if (sret < 0) {
            saw_packet_error = true;
            continue;
        }
        bool any = false;
        enum DrainResult dr = drain_decoded_audio_frames(
            dec,
            decoded,
            &res,
            src_channels,
            src_rate,
            time_base,
            stream_start_ticks,
            window_start,
            has_window_end,
            window_end,
            seeked,
            &has_cursor,
            &cursor_48k,
            max_interleaved_samples,
            out,
            &any,
            out_err_code,
            err_buf,
            err_cap
        );
        if (dr == DRAIN_NEED_FALLBACK) {
            mix_resampler_free(&res);
            av_frame_free(&decoded);
            av_packet_free(&pkt);
            mix_buf_free_contents(out);
            return PASS_NEED_FALLBACK;
        }
        if (dr == DRAIN_ERROR) {
            mix_resampler_free(&res);
            av_frame_free(&decoded);
            av_packet_free(&pkt);
            mix_buf_free_contents(out);
            return PASS_ERROR;
        }
        if (any) decoded_any_frame = true;

        if (has_cursor && has_stop_at && cursor_48k >= stop_at_48k) {
            reached_window_end = true;
            break;
        }
    }

    if (!reached_window_end) {
        (void)avcodec_send_packet(dec, NULL);
        bool any = false;
        enum DrainResult dr = drain_decoded_audio_frames(
            dec,
            decoded,
            &res,
            src_channels,
            src_rate,
            time_base,
            stream_start_ticks,
            window_start,
            has_window_end,
            window_end,
            seeked,
            &has_cursor,
            &cursor_48k,
            max_interleaved_samples,
            out,
            &any,
            out_err_code,
            err_buf,
            err_cap
        );
        if (dr == DRAIN_NEED_FALLBACK) {
            mix_resampler_free(&res);
            av_frame_free(&decoded);
            av_packet_free(&pkt);
            mix_buf_free_contents(out);
            return PASS_NEED_FALLBACK;
        }
        if (dr == DRAIN_ERROR) {
            mix_resampler_free(&res);
            av_frame_free(&decoded);
            av_packet_free(&pkt);
            mix_buf_free_contents(out);
            return PASS_ERROR;
        }
        if (any) decoded_any_frame = true;

        if (res.initialized && res.swr) {
            int64_t flush_cursor = has_cursor ? cursor_48k : 0;
            int frc = flush_resampler_tail(
                &res,
                window_start,
                has_window_end,
                window_end,
                &flush_cursor,
                max_interleaved_samples,
                out,
                err_buf,
                err_cap
            );
            if (frc != MIX_OK) {
                mix_resampler_free(&res);
                av_frame_free(&decoded);
                av_packet_free(&pkt);
                mix_buf_free_contents(out);
                *out_err_code = frc;
                return PASS_ERROR;
            }
        }
    }

    mix_resampler_free(&res);
    av_frame_free(&decoded);
    av_packet_free(&pkt);

    if (!decoded_any_frame && saw_packet_error) {
        mix_buf_free_contents(out);
        set_err(err_buf, err_cap, "audio stream produced no decodable frames");
        *out_err_code = MIX_ERR_DECODE_FAILED;
        return PASS_ERROR;
    }

    if (seeked && !decoded_any_frame) {
        mix_buf_free_contents(out);
        return PASS_NEED_FALLBACK;
    }

    return PASS_COMPLETED;
}

static int open_audio_input_and_decoder(
    const char *path,
    AVFormatContext **out_ictx,
    AVCodecContext **out_dec,
    int *out_stream_idx,
    AVRational *out_tb,
    int64_t *out_start_ticks,
    int *out_rate,
    int *out_channels,
    char *err_buf,
    size_t err_cap
) {
    AVFormatContext *ictx = NULL;
    int av_rc = media_open(&ictx, path, err_buf, err_cap);
    if (av_rc < 0) {
        return MIX_ERR_OPEN_FAILED;
    }
    int aidx = av_find_best_stream(ictx, AVMEDIA_TYPE_AUDIO, -1, -1, NULL, 0);
    if (aidx < 0) {
        set_err(err_buf, err_cap, path);
        avformat_close_input(&ictx);
        return MIX_ERR_NO_AUDIO_STREAM;
    }
    AVStream *stream = ictx->streams[aidx];
    int64_t start_ticks = 0;
    int trc = extract_stream_start_ticks(ictx, stream, &start_ticks);
    if (trc != MIX_OK) {
        set_err(err_buf, err_cap, "audio stream start_time conversion overflow");
        avformat_close_input(&ictx);
        return trc;
    }

    const AVCodec *codec = avcodec_find_decoder(stream->codecpar->codec_id);
    if (!codec) {
        set_err(err_buf, err_cap, "decoder not found for audio stream");
        avformat_close_input(&ictx);
        return MIX_ERR_OPEN_FAILED;
    }
    AVCodecContext *dec = avcodec_alloc_context3(codec);
    if (!dec) {
        set_err(err_buf, err_cap, "failed to allocate audio decoder context");
        avformat_close_input(&ictx);
        return MIX_ERR_OPEN_FAILED;
    }
    av_rc = avcodec_parameters_to_context(dec, stream->codecpar);
    if (av_rc < 0) {
        format_av_err(av_rc, err_buf, err_cap);
        avcodec_free_context(&dec);
        avformat_close_input(&ictx);
        return MIX_ERR_OPEN_FAILED;
    }
    av_rc = avcodec_open2(dec, codec, NULL);
    if (av_rc < 0) {
        format_av_err(av_rc, err_buf, err_cap);
        avcodec_free_context(&dec);
        avformat_close_input(&ictx);
        return MIX_ERR_OPEN_FAILED;
    }
    int rate = dec->sample_rate;
    int channels = dec->ch_layout.nb_channels;
    if (rate <= 0 || channels <= 0) {
        set_err(err_buf, err_cap, "audio stream has zero sample rate or channel count");
        avcodec_free_context(&dec);
        avformat_close_input(&ictx);
        return MIX_ERR_UNSUPPORTED_FORMAT;
    }

    *out_ictx = ictx;
    *out_dec = dec;
    *out_stream_idx = aidx;
    *out_tb = stream->time_base;
    *out_start_ticks = start_ticks;
    *out_rate = rate;
    *out_channels = channels;
    return MIX_OK;
}

int32_t mix_decode_window_48k_stereo(
    const uint8_t *path_ptr,
    size_t path_len,
    uint64_t window_start,
    uint32_t has_window_end_u32,
    uint64_t window_end,
    uint64_t *out_handle,
    uint64_t *out_sample_count,
    uint8_t *err_buf,
    size_t err_cap,
    int32_t *out_errno
) {
    if (out_handle) *out_handle = 0;
    if (out_sample_count) *out_sample_count = 0;
    if (out_errno) *out_errno = 0;

    if (has_forbidden_path_bytes_or_parent(path_ptr, path_len)) {
        set_err((char *)err_buf, err_cap, "path traversal rejected");
        return MIX_ERR_PATH_TRAVERSAL;
    }
    ensure_ffmpeg_init();

    bool has_window_end = (has_window_end_u32 != 0U);
    if (has_window_end) {
        if (window_end < window_start) {
            snprintf(
                (char *)err_buf,
                err_cap,
                "invalid audio decode window [%llu, %llu)",
                (unsigned long long)window_start,
                (unsigned long long)window_end
            );
            return MIX_ERR_ENCODE_FAILED;
        }
        uint64_t window_frames = window_end - window_start;
        if (window_frames > MIX_MAX_AUDIO_SAMPLES) {
            snprintf(
                (char *)err_buf,
                err_cap,
                "requested audio window (%llu frames) exceeds maximum supported limit (%llu frames)",
                (unsigned long long)window_frames,
                (unsigned long long)MIX_MAX_AUDIO_SAMPLES
            );
            return MIX_ERR_DECODE_FAILED;
        }
    }

    char *path = dup_path_slice(path_ptr, path_len);
    if (!path) {
        set_err((char *)err_buf, err_cap, "out of memory duplicating path");
        return MIX_ERR_OPEN_FAILED;
    }

    struct stat st;
    if (stat(path, &st) != 0) {
        if (out_errno) *out_errno = errno;
        set_err((char *)err_buf, err_cap, strerror(errno));
        free(path);
        return MIX_ERR_IO;
    }
    if (!S_ISREG(st.st_mode) || st.st_size == 0) {
        set_err((char *)err_buf, err_cap, "expected a non-empty regular audio media file");
        free(path);
        return MIX_ERR_OPEN_FAILED;
    }

    AVFormatContext *ictx = NULL;
    AVCodecContext *dec = NULL;
    int audio_stream_idx = -1;
    AVRational time_base = {0, 1};
    int64_t stream_start_ticks = 0;
    int src_rate = 0;
    int src_channels = 0;

    int orc = open_audio_input_and_decoder(
        path,
        &ictx,
        &dec,
        &audio_stream_idx,
        &time_base,
        &stream_start_ticks,
        &src_rate,
        &src_channels,
        (char *)err_buf,
        err_cap
    );
    if (orc != MIX_OK) {
        free(path);
        return orc;
    }

    if (has_window_end && window_end == window_start) {
        avcodec_free_context(&dec);
        avformat_close_input(&ictx);
        free(path);
        MixPcmBuf *empty = (MixPcmBuf *)calloc(1, sizeof(MixPcmBuf));
        if (!empty) {
            set_err((char *)err_buf, err_cap, "out of memory allocating PCM handle");
            return MIX_ERR_DECODE_FAILED;
        }
        if (out_handle) *out_handle = (uint64_t)(uintptr_t)empty;
        if (out_sample_count) *out_sample_count = 0;
        return MIX_OK;
    }

    bool seeked = false;
    if (window_start > 0) {
        int64_t target_ticks = 0;
        int trc = sample_to_ticks_c(window_start, MIX_TARGET_SAMPLE_RATE, &target_ticks);
        if (trc != MIX_OK) {
            avcodec_free_context(&dec);
            avformat_close_input(&ictx);
            free(path);
            set_err((char *)err_buf, err_cap, "seek target ticks overflow");
            return trc;
        }
        int64_t preroll = MIX_SEEK_PREROLL_MS * (MIX_TICKS_PER_SECOND / 1000LL);
        int64_t seek_rel = sat_sub_i64(target_ticks, preroll);
        if (seek_rel < 0) seek_rel = 0;
        if (seek_rel > 0) {
            int64_t abs_seek = 0;
            if (ckd_add(&abs_seek, stream_start_ticks, seek_rel)) {
                avcodec_free_context(&dec);
                avformat_close_input(&ictx);
                free(path);
                set_err((char *)err_buf, err_cap, "seek timestamp overflow");
                return MIX_ERR_TIME_OVERFLOW;
            }
            int64_t seek_us = 0;
            trc = ticks_to_time_base(abs_seek, 1LL, (int64_t)AV_TIME_BASE, &seek_us);
            if (trc != MIX_OK) {
                avcodec_free_context(&dec);
                avformat_close_input(&ictx);
                free(path);
                set_err((char *)err_buf, err_cap, "seek timebase conversion overflow");
                return trc;
            }
            if (avformat_seek_file(ictx, -1, INT64_MIN, seek_us, seek_us, 0) >= 0) {
                avcodec_flush_buffers(dec);
                seeked = true;
            }
        }
    }

    MixPcmBuf *buf = (MixPcmBuf *)calloc(1, sizeof(MixPcmBuf));
    if (!buf) {
        avcodec_free_context(&dec);
        avformat_close_input(&ictx);
        free(path);
        set_err((char *)err_buf, err_cap, "out of memory allocating PCM handle");
        return MIX_ERR_DECODE_FAILED;
    }

    int err_code = MIX_ERR_DECODE_FAILED;
    enum PassResult pr = run_audio_decode_window_pass(
        ictx,
        audio_stream_idx,
        time_base,
        stream_start_ticks,
        dec,
        src_channels,
        src_rate,
        window_start,
        has_window_end,
        window_end,
        seeked,
        buf,
        &err_code,
        (char *)err_buf,
        err_cap
    );

    if (pr == PASS_NEED_FALLBACK) {
        int64_t start_us = 0;
        int trc = ticks_to_time_base(stream_start_ticks, 1LL, (int64_t)AV_TIME_BASE, &start_us);
        if (trc != MIX_OK) {
            mix_buf_free_contents(buf);
            free(buf);
            avcodec_free_context(&dec);
            avformat_close_input(&ictx);
            free(path);
            set_err((char *)err_buf, err_cap, "fallback seek start time overflow");
            return trc;
        }
        bool sought_back =
            (avformat_seek_file(ictx, -1, INT64_MIN, start_us, start_us, 0) >= 0)
            || (avformat_seek_file(ictx, -1, INT64_MIN, 0, INT64_MAX, 0) >= 0);

        if (!sought_back) {
            avcodec_free_context(&dec);
            avformat_close_input(&ictx);
            int rrc = open_audio_input_and_decoder(
                path,
                &ictx,
                &dec,
                &audio_stream_idx,
                &time_base,
                &stream_start_ticks,
                &src_rate,
                &src_channels,
                (char *)err_buf,
                err_cap
            );
            if (rrc != MIX_OK) {
                mix_buf_free_contents(buf);
                free(buf);
                free(path);
                return rrc;
            }
        } else {
            avcodec_flush_buffers(dec);
        }

        pr = run_audio_decode_window_pass(
            ictx,
            audio_stream_idx,
            time_base,
            stream_start_ticks,
            dec,
            src_channels,
            src_rate,
            window_start,
            has_window_end,
            window_end,
            false,
            buf,
            &err_code,
            (char *)err_buf,
            err_cap
        );
        if (pr == PASS_NEED_FALLBACK) {
            set_err(
                (char *)err_buf,
                err_cap,
                sought_back
                    ? "audio stream failed to anchor after fallback seek"
                    : "audio stream failed to anchor after fallback reopen"
            );
            err_code = MIX_ERR_DECODE_FAILED;
            pr = PASS_ERROR;
        }
    }

    avcodec_free_context(&dec);
    avformat_close_input(&ictx);
    free(path);

    if (pr != PASS_COMPLETED) {
        mix_buf_free_contents(buf);
        free(buf);
        return err_code;
    }

    if (out_handle) *out_handle = (uint64_t)(uintptr_t)buf;
    if (out_sample_count) *out_sample_count = (uint64_t)buf->len;
    return MIX_OK;
}

// Audio that is read once from start to end. It opens its file once and never seeks.
typedef struct {
    AVFormatContext *ictx;
    AVCodecContext *dec;
    AVPacket *pkt;
    AVFrame *decoded;
    MixResampler res;
    int stream_idx;
    AVRational time_base;
    int64_t start_ticks;
    int src_rate;
    int src_channels;
    int64_t cursor_48k;
    // Decoded samples that nobody took yet: `pending.data[taken..pending.len]`.
    MixPcmBuf pending;
    size_t taken;
    int bad_reads;
    bool decoded_any;
    bool saw_packet_error;
    bool at_end;
} MixStream;

void mix_stream_close(uint64_t handle) {
    if (handle == 0) return;
    MixStream *s = (MixStream *)(uintptr_t)handle;
    mix_buf_free_contents(&s->pending);
    mix_resampler_free(&s->res);
    av_frame_free(&s->decoded);
    av_packet_free(&s->pkt);
    avcodec_free_context(&s->dec);
    avformat_close_input(&s->ictx);
    free(s);
}

int32_t mix_stream_open(
    const uint8_t *path_ptr,
    size_t path_len,
    uint64_t *out_handle,
    uint8_t *err_buf,
    size_t err_cap,
    int32_t *out_errno
) {
    if (out_errno) *out_errno = 0;
    if (!out_handle) return MIX_ERR_OPEN_FAILED;
    *out_handle = 0;
    if (has_forbidden_path_bytes_or_parent(path_ptr, path_len)) {
        set_err((char *)err_buf, err_cap, "path traversal rejected");
        return MIX_ERR_PATH_TRAVERSAL;
    }
    ensure_ffmpeg_init();
    char *path = dup_path_slice(path_ptr, path_len);
    if (!path) {
        set_err((char *)err_buf, err_cap, "out of memory duplicating path");
        return MIX_ERR_OPEN_FAILED;
    }
    struct stat st;
    if (stat(path, &st) != 0) {
        if (out_errno) *out_errno = errno;
        set_err((char *)err_buf, err_cap, strerror(errno));
        free(path);
        return MIX_ERR_IO;
    }
    if (!S_ISREG(st.st_mode) || st.st_size == 0) {
        set_err((char *)err_buf, err_cap, "expected a non-empty regular audio media file");
        free(path);
        return MIX_ERR_OPEN_FAILED;
    }
    MixStream *s = (MixStream *)calloc(1, sizeof(MixStream));
    if (!s) {
        set_err((char *)err_buf, err_cap, "out of memory allocating audio stream");
        free(path);
        return MIX_ERR_DECODE_FAILED;
    }
    int rc = open_audio_input_and_decoder(
        path, &s->ictx, &s->dec, &s->stream_idx, &s->time_base, &s->start_ticks,
        &s->src_rate, &s->src_channels, (char *)err_buf, err_cap
    );
    free(path);
    if (rc == MIX_OK) {
        s->pkt = av_packet_alloc();
        s->decoded = av_frame_alloc();
        if (!s->pkt || !s->decoded) {
            set_err((char *)err_buf, err_cap, "failed to allocate FFmpeg packet/frame");
            rc = MIX_ERR_DECODE_FAILED;
        }
    }
    if (rc != MIX_OK) {
        mix_stream_close((uint64_t)(uintptr_t)s);
        return rc;
    }
    *out_handle = (uint64_t)(uintptr_t)s;
    return MIX_OK;
}

// Decodes what the decoder has into `pending`, which nobody has anything left in.
static int stream_drain(MixStream *s, char *err_buf, size_t err_cap) {
    bool has_cursor = true;
    bool any = false;
    int err_code = MIX_ERR_DECODE_FAILED;
    enum DrainResult dr = drain_decoded_audio_frames(
        s->dec, s->decoded, &s->res, s->src_channels, s->src_rate, s->time_base, s->start_ticks,
        (uint64_t)s->cursor_48k, false, 0, false, &has_cursor, &s->cursor_48k,
        (size_t)MIX_MAX_AUDIO_SAMPLES * MIX_TARGET_CHANNELS, &s->pending, &any, &err_code, err_buf, err_cap
    );
    if (any) s->decoded_any = true;
    return dr == DRAIN_OK ? MIX_OK : err_code;
}

// Reads on until `pending` holds something, or the audio is over.
static int stream_fill(MixStream *s, char *err_buf, size_t err_cap) {
    s->pending.len = 0;
    s->taken = 0;
    while (s->pending.len == 0 && !s->at_end) {
        int r = av_read_frame(s->ictx, s->pkt);
        if (r == AVERROR_INVALIDDATA) {
            s->saw_packet_error = true;
            if (++s->bad_reads < MIX_MAX_CONSECUTIVE_INVALID_READS) continue;
        }
        if (r >= 0) {
            s->bad_reads = 0;
            int sret = 0;
            bool is_ours = s->pkt->stream_index == s->stream_idx;
            if (is_ours) sret = avcodec_send_packet(s->dec, s->pkt);
            av_packet_unref(s->pkt);
            if (sret < 0) s->saw_packet_error = true;
            if (!is_ours || sret < 0) continue;
            int rc = stream_drain(s, err_buf, err_cap);
            if (rc != MIX_OK) return rc;
            continue;
        }
        s->at_end = true;
        uint64_t from = (uint64_t)s->cursor_48k;
        (void)avcodec_send_packet(s->dec, NULL);
        int rc = stream_drain(s, err_buf, err_cap);
        if (rc != MIX_OK) return rc;
        rc = flush_resampler_tail(
            &s->res, from, false, 0, &s->cursor_48k,
            (size_t)MIX_MAX_AUDIO_SAMPLES * MIX_TARGET_CHANNELS, &s->pending, err_buf, err_cap
        );
        if (rc != MIX_OK) return rc;
        if (!s->decoded_any && s->saw_packet_error) {
            set_err(err_buf, err_cap, "audio stream produced no decodable frames");
            return MIX_ERR_DECODE_FAILED;
        }
    }
    return MIX_OK;
}

// Puts the next samples into `dst`, as many as fit. Fewer than that only at the end of the audio.
int32_t mix_stream_read(
    uint64_t handle,
    float *dst,
    size_t dst_len,
    uint64_t *out_samples,
    uint8_t *err_buf,
    size_t err_cap
) {
    if (out_samples) *out_samples = 0;
    if (handle == 0 || !dst || !out_samples) {
        set_err((char *)err_buf, err_cap, "no open audio stream");
        return MIX_ERR_DECODE_FAILED;
    }
    MixStream *s = (MixStream *)(uintptr_t)handle;
    size_t done = 0;
    while (done < dst_len) {
        if (s->taken == s->pending.len) {
            int rc = stream_fill(s, (char *)err_buf, err_cap);
            if (rc != MIX_OK) return rc;
            if (s->pending.len == 0) break;
        }
        size_t n = s->pending.len - s->taken;
        if (n > dst_len - done) n = dst_len - done;
        memcpy(dst + done, s->pending.data + s->taken, n * sizeof(float));
        s->taken += n;
        done += n;
    }
    *out_samples = (uint64_t)done;
    return MIX_OK;
}

uint64_t mix_pcm_buf_copy(uint64_t handle, float *dst, size_t dst_len) {
    if (handle == 0 || !dst || dst_len == 0) return 0;
    const MixPcmBuf *b = (const MixPcmBuf *)(uintptr_t)handle;
    size_t n = (b->len < dst_len) ? b->len : dst_len;
    if (n > 0 && b->data != NULL) {
        memcpy(dst, b->data, n * sizeof(float));
    }
    return (uint64_t)n;
}

void mix_pcm_buf_free(uint64_t handle) {
    if (handle == 0) return;
    MixPcmBuf *b = (MixPcmBuf *)(uintptr_t)handle;
    mix_buf_free_contents(b);
    free(b);
}
