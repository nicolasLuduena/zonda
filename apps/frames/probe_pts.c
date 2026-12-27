// C23 FFmpeg container A/V stream start_pts and duration probing for `frames` (`inspect_export`).
// Separated from `frames.c` to stay within the `tools/file-size-ratchet.tsv` line cap.
#if defined(__clang__)
#pragma STDC FP_CONTRACT OFF
#elif defined(__GNUC__)
#pragma GCC optimize("fp-contract=off")
#endif

#include "../platform_compat.h"

#include <errno.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include <libavformat/avformat.h>
#include <libavutil/avutil.h>
#include <libavutil/rational.h>

#include "../media_open/ffmpeg_once.h"
#include "../media_open/media_open.h"

enum ProbePtsStatus {
    PROBE_PTS_OK = 0,
    PROBE_PTS_ERR_PATH_TRAVERSAL = 1,
    PROBE_PTS_ERR_IO = 2,
    PROBE_PTS_ERR_OPEN_FAILED = 3,
};

typedef struct FramesAvStartPtsRaw {
    uint32_t has_video;
    uint32_t has_audio;
    int64_t video_start_us;
    int64_t video_duration_us;
    int64_t audio_start_us;
    int64_t audio_duration_us;
} FramesAvStartPtsRaw;

static void probe_pts_set_err(uint8_t *buf, size_t cap, const char *msg) {
    if (!buf || cap == 0) return;
    if (!msg) {
        buf[0] = '\0';
        return;
    }
    snprintf((char *)buf, cap, "%s", msg);
}

static char *probe_pts_dup_path(const uint8_t *ptr, size_t len) {
    char *s = malloc(len + 1);
    if (!s) return NULL;
    if (len > 0 && ptr) memcpy(s, ptr, len);
    s[len] = '\0';
    return s;
}

static bool probe_pts_has_forbidden_path(const uint8_t *bytes, size_t len) {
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

static int probe_pts_validate_file(
    const uint8_t *path_ptr,
    size_t path_len,
    char **out_path,
    uint8_t *err_buf,
    size_t err_cap,
    int32_t *out_errno
) {
    *out_path = NULL;
    if (out_errno) *out_errno = 0;
    if (probe_pts_has_forbidden_path(path_ptr, path_len)) {
        probe_pts_set_err(err_buf, err_cap, "path traversal rejected");
        return PROBE_PTS_ERR_PATH_TRAVERSAL;
    }
    char *path = probe_pts_dup_path(path_ptr, path_len);
    if (!path) {
        probe_pts_set_err(err_buf, err_cap, "out of memory");
        return PROBE_PTS_ERR_OPEN_FAILED;
    }
    zonda_file_id lst;
    if (zonda_lstat_utf8(path, &lst) != 0) {
        int e = errno;
        if (out_errno) *out_errno = e;
        probe_pts_set_err(err_buf, err_cap, strerror(e));
        free(path);
        return PROBE_PTS_ERR_IO;
    }
    if (lst.is_symlink) {
        probe_pts_set_err(err_buf, err_cap, "symlinked media files are refused");
        free(path);
        return PROBE_PTS_ERR_OPEN_FAILED;
    }
    if (!lst.is_reg || lst.size <= 0) {
        probe_pts_set_err(err_buf, err_cap, "expected a non-empty regular video file");
        free(path);
        return PROBE_PTS_ERR_OPEN_FAILED;
    }
    *out_path = path;
    return PROBE_PTS_OK;
}

static int probe_pts_best_video_stream(AVFormatContext *ictx) {
    int best = av_find_best_stream(ictx, AVMEDIA_TYPE_VIDEO, -1, -1, NULL, 0);
    if (best >= 0 && !(ictx->streams[best]->disposition & AV_DISPOSITION_ATTACHED_PIC)) {
        return best;
    }
    for (unsigned int i = 0; i < ictx->nb_streams; i++) {
        AVStream *st = ictx->streams[i];
        if (st->codecpar->codec_type == AVMEDIA_TYPE_VIDEO
            && !(st->disposition & AV_DISPOSITION_ATTACHED_PIC)) {
            return (int)i;
        }
    }
    return -1;
}

static int64_t probe_pts_ts_to_us(int64_t ts, AVRational tb) {
    if (ts == AV_NOPTS_VALUE || tb.num <= 0 || tb.den <= 0) return 0;
    return av_rescale_q(ts, tb, (AVRational){1, 1000000});
}

int32_t frames_probe_av_start_pts(
    const uint8_t *path_ptr,
    size_t path_len,
    FramesAvStartPtsRaw *out_pts,
    uint8_t *err_buf,
    size_t err_cap,
    int32_t *out_errno
) {
    if (out_pts) memset(out_pts, 0, sizeof(*out_pts));
    char *path = NULL;
    int rc = probe_pts_validate_file(path_ptr, path_len, &path, err_buf, err_cap, out_errno);
    if (rc != PROBE_PTS_OK) return rc;

    zonda_ffmpeg_quiet_once();
    AVFormatContext *ictx = NULL;
    int av_rc = media_open(&ictx, path, (char *)err_buf, err_cap);
    free(path);
    if (av_rc < 0) return PROBE_PTS_ERR_OPEN_FAILED;

    int vidx = probe_pts_best_video_stream(ictx);
    if (vidx >= 0 && out_pts) {
        AVStream *vs = ictx->streams[vidx];
        out_pts->has_video = 1u;
        out_pts->video_start_us = probe_pts_ts_to_us(vs->start_time, vs->time_base);
        out_pts->video_duration_us = (vs->duration > 0 && vs->duration != AV_NOPTS_VALUE)
            ? probe_pts_ts_to_us(vs->duration, vs->time_base)
            : ((ictx->duration > 0 && ictx->duration != AV_NOPTS_VALUE) ? ictx->duration : 0);
    }
    int aidx = av_find_best_stream(ictx, AVMEDIA_TYPE_AUDIO, -1, -1, NULL, 0);
    if (aidx >= 0 && out_pts) {
        AVStream *as = ictx->streams[aidx];
        out_pts->has_audio = 1u;
        out_pts->audio_start_us = probe_pts_ts_to_us(as->start_time, as->time_base);
        out_pts->audio_duration_us = (as->duration > 0 && as->duration != AV_NOPTS_VALUE)
            ? probe_pts_ts_to_us(as->duration, as->time_base)
            : ((ictx->duration > 0 && ictx->duration != AV_NOPTS_VALUE) ? ictx->duration : 0);
    }

    avformat_close_input(&ictx);
    return PROBE_PTS_OK;
}
