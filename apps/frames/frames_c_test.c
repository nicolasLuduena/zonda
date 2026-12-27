// Standalone C23 sanitizer test suite for `frames.c` (compile with ASan+LSan+UBSan or TSan).
// Exercises time arithmetic, video probing, synchronous sessions, YUV420P->RGBA8 conversion,
// and concurrent multi-thread session safety.
#include "frames.c"

#if !defined(_WIN32)
#include <sys/stat.h>
#endif

typedef struct FramesAvStartPtsRaw {
    uint32_t has_video;
    uint32_t has_audio;
    int64_t video_start_us;
    int64_t video_duration_us;
    int64_t audio_start_us;
    int64_t audio_duration_us;
} FramesAvStartPtsRaw;

extern int32_t frames_probe_av_start_pts(
    const uint8_t *path_ptr,
    size_t path_len,
    FramesAvStartPtsRaw *out_pts,
    uint8_t *err_buf,
    size_t err_cap,
    int32_t *out_errno
);

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define CHECK(cond) do { \
    if (!(cond)) { \
        fprintf(stderr, "FAIL %s:%d: %s\n", __FILE__, __LINE__, #cond); \
        return 1; \
    } \
} while (0)

static uint64_t test_fnv1a64(const uint8_t *data, size_t len) {
    uint64_t h = 14695981039346656037ULL;
    for (size_t i = 0; i < len; i++) {
        h ^= data[i];
        h *= 1099511628211ULL;
    }
    return h;
}

static int test_time_math(void) {
    int64_t ticks = 0;
    CHECK(ticks_from_time_base(1000, 1, 1000, &ticks) == FRAMES_OK);
    CHECK(ticks == TICKS_PER_SECOND);
    CHECK(ticks_from_time_base(-1, 1, 2, &ticks) == FRAMES_OK);
    CHECK(ticks == -TICKS_PER_SECOND / 2);
    CHECK(ticks_from_time_base(1, 1, 0, &ticks) == FRAMES_ERR_TIME_ZERO_DEN);
    CHECK(ticks_from_time_base(1, 0, 1, &ticks) == FRAMES_ERR_TIME_ZERO_DEN);
    CHECK(ticks_from_time_base(1, -1, 1, &ticks) == FRAMES_ERR_TIME_ZERO_DEN);
    CHECK(ticks_from_time_base(1, 1, -1, &ticks) == FRAMES_ERR_TIME_ZERO_DEN);
    CHECK(ticks_from_time_base(INT64_MAX, 1, 1, &ticks) == FRAMES_ERR_TIME_OVERFLOW);
    return 0;
}

static int test_probe_session_and_yuv(const char *tmp_dir, const char *fixtures_dir) {
    char mp4[512], rot[512], yuv444[512], corrupt[512], sym[512];
    snprintf(mp4, sizeof(mp4), "%s/v1_bt709_quads.mp4", fixtures_dir);
    snprintf(rot, sizeof(rot), "%s/media_rot90.mp4", fixtures_dir);
    snprintf(yuv444, sizeof(yuv444), "%s/v1_yuv444p_clip.mp4", fixtures_dir);
    snprintf(corrupt, sizeof(corrupt), "%s/corrupt_frames.mp4", tmp_dir);
    snprintf(sym, sizeof(sym), "%s/link_frames.mp4", tmp_dir);

    FILE *cf = fopen(corrupt, "wb");
    CHECK(cf && fwrite("garbage-video-bytes", 1, 19, cf) == 19 && fclose(cf) == 0);
    (void)zonda_unlink_utf8(sym);
    CHECK(frames_test_symlink((const uint8_t *)mp4, strlen(mp4), (const uint8_t *)sym, strlen(sym)) == 0);

    FramesProbeRaw probe = { 0 };
    uint8_t codec[64] = { 0 }, err[512] = { 0 };
    uint64_t codec_len = 0;
    int32_t err_no = 0;
    uint32_t bad_w = 0, bad_h = 0;

    // Adversarial paths rejected before FFmpeg opens anything.
    CHECK(frames_probe_video((const uint8_t *)"../x.mp4", 8, &probe, codec, sizeof(codec), &codec_len, err, sizeof(err), &err_no, &bad_w, &bad_h) == FRAMES_ERR_PATH_TRAVERSAL);
    CHECK(frames_probe_video((const uint8_t *)sym, strlen(sym), &probe, codec, sizeof(codec), &codec_len, err, sizeof(err), &err_no, &bad_w, &bad_h) == FRAMES_ERR_OPEN_FAILED);
    CHECK(frames_probe_video((const uint8_t *)corrupt, strlen(corrupt), &probe, codec, sizeof(codec), &codec_len, err, sizeof(err), &err_no, &bad_w, &bad_h) == FRAMES_ERR_OPEN_FAILED);

    // Valid probes & synchronous session decodes across standard, rotated, and YUV444 clips.
    const char *clips[] = { mp4, rot, yuv444 };
    for (size_t c = 0; c < sizeof(clips) / sizeof(clips[0]); c++) {
        uint64_t handle = 0;
        CHECK(frames_session_open((const uint8_t *)clips[c], strlen(clips[c]), &handle, &probe, codec, sizeof(codec), &codec_len, err, sizeof(err), &err_no, &bad_w, &bad_h) == FRAMES_OK);
        CHECK(handle != 0 && probe.width > 0 && probe.height > 0);

        size_t y_cap = (size_t)probe.width * probe.height;
        size_t uv_cap = ((size_t)(probe.width + 1u) / 2u) * ((size_t)(probe.height + 1u) / 2u);
        uint8_t *y = malloc(y_cap);
        uint8_t *u = malloc(uv_cap);
        uint8_t *v = malloc(uv_cap);
        uint8_t *rgba = malloc(y_cap * 4u);
        CHECK(y && u && v && rgba);

        const int64_t targets[] = { 0, TICKS_PER_SECOND / 4, TICKS_PER_SECOND / 2, 0 };
        for (size_t i = 0; i < sizeof(targets) / sizeof(targets[0]); i++) {
            FramesFrameMeta meta = { 0 };
            CHECK(frames_session_decode_at(handle, targets[i], &meta, y, y_cap, u, uv_cap, v, uv_cap, err, sizeof(err), &bad_w, &bad_h) == FRAMES_OK);
            CHECK(meta.width == probe.width && meta.height == probe.height);
            size_t rgba_len = (size_t)meta.width * meta.height * 4u;
            CHECK(frames_yuv420p_to_rgba8(meta.width, meta.height, meta.y_stride, meta.uv_stride, meta.color_space, meta.color_range,
                                          y, (size_t)meta.y_stride * meta.height,
                                          u, (size_t)meta.uv_stride * ((meta.height + 1u) / 2u),
                                          v, (size_t)meta.uv_stride * ((meta.height + 1u) / 2u),
                                          rgba, rgba_len) == FRAMES_OK);
            CHECK(rgba[3] == 255u && test_fnv1a64(rgba, rgba_len) != 0ULL);
        }
        CHECK(frames_session_decoded_frame_count(handle) > 0);
        (void)frames_session_seek_count(handle);
        frames_session_destroy(handle);
        free(y); free(u); free(v); free(rgba);
    }

    // Null/invalid handle safety.
    frames_session_destroy(0);

    // >8,192 px wide video (8448x64) probes and decodes cleanly without crashing.
    char wide[512];
    snprintf(wide, sizeof(wide), "%s/wide_8448x64.mp4", tmp_dir);
    CHECK(frames_test_make_long_h264_mp4((const uint8_t *)wide, strlen(wide), 8448u, 64u, 10u, 1u, 3u) == FRAMES_OK);
    {
        uint64_t wh = 0;
        FramesProbeRaw wprobe = { 0 };
        CHECK(frames_session_open((const uint8_t *)wide, strlen(wide), &wh, &wprobe, codec, sizeof(codec), &codec_len, err, sizeof(err), &err_no, &bad_w, &bad_h) == FRAMES_OK);
        CHECK(wh != 0 && wprobe.width == 8448u && wprobe.height == 64u);
        size_t wy = (size_t)wprobe.width * wprobe.height;
        size_t wuv = ((size_t)(wprobe.width + 1u) / 2u) * ((size_t)(wprobe.height + 1u) / 2u);
        uint8_t *y = malloc(wy), *u = malloc(wuv), *v = malloc(wuv);
        CHECK(y && u && v);
        FramesFrameMeta wm = { 0 };
        CHECK(frames_session_decode_at(wh, 0, &wm, y, wy, u, wuv, v, wuv, err, sizeof(err), &bad_w, &bad_h) == FRAMES_OK);
        CHECK(wm.width == 8448u && wm.height == 64u);
        frames_session_destroy(wh);
        free(y); free(u); free(v);
    }

    (void)zonda_unlink_utf8(sym);
    return 0;
}

typedef struct {
    const char *path;
    int worker_id;
    int failed;
} SessionWorkerArg;

static void *session_stress_thread(void *arg) {
    SessionWorkerArg *a = (SessionWorkerArg *)arg;
    FramesProbeRaw probe = { 0 };
    uint8_t codec[64] = { 0 }, err[512] = { 0 };
    uint64_t codec_len = 0, handle = 0;
    int32_t err_no = 0;
    uint32_t bad_w = 0, bad_h = 0;

    if (frames_session_open((const uint8_t *)a->path, strlen(a->path), &handle, &probe, codec, sizeof(codec), &codec_len, err, sizeof(err), &err_no, &bad_w, &bad_h) != FRAMES_OK || handle == 0) {
        a->failed = 1;
        return NULL;
    }

    size_t y_cap = (size_t)probe.width * probe.height;
    size_t uv_cap = ((size_t)(probe.width + 1u) / 2u) * ((size_t)(probe.height + 1u) / 2u);
    uint8_t *y = malloc(y_cap);
    uint8_t *u = malloc(uv_cap);
    uint8_t *v = malloc(uv_cap);
    if (!y || !u || !v) {
        free(y); free(u); free(v);
        frames_session_destroy(handle);
        a->failed = 1;
        return NULL;
    }

    for (int i = 0; i < 30; i++) {
        int64_t t = (int64_t)((i * 7 + a->worker_id * 3) % 10) * (TICKS_PER_SECOND / 10);
        FramesFrameMeta meta = { 0 };
        if (frames_session_decode_at(handle, t, &meta, y, y_cap, u, uv_cap, v, uv_cap, err, sizeof(err), &bad_w, &bad_h) != FRAMES_OK) {
            a->failed = 1;
            break;
        }
    }

    frames_session_destroy(handle);
    free(y); free(u); free(v);
    return NULL;
}

static int test_concurrent_sessions(const char *fixtures_dir) {
    char mp4[512];
    snprintf(mp4, sizeof(mp4), "%s/p5_av_sample.mp4", fixtures_dir);

    SessionWorkerArg args[4];
    zonda_thread_t threads[4];
    for (int i = 0; i < 4; i++) {
        args[i] = (SessionWorkerArg){ .path = mp4, .worker_id = i, .failed = 0 };
        CHECK(zonda_thread_create(&threads[i], session_stress_thread, &args[i]) == 0);
    }
    for (int i = 0; i < 4; i++) {
        zonda_thread_join(threads[i]);
        CHECK(args[i].failed == 0);
    }
    return 0;
}

static int test_probe_pts(const char *tmp_dir, const char *fixtures_dir) {
    char av_mp4[512], corrupt[512], sym[512], hls[512], concat[512];
    snprintf(av_mp4, sizeof(av_mp4), "%s/p5_av_sample.mp4", fixtures_dir);
    snprintf(corrupt, sizeof(corrupt), "%s/corrupt_pts.mp4", tmp_dir);
    snprintf(sym, sizeof(sym), "%s/sym_pts.mp4", tmp_dir);
    snprintf(hls, sizeof(hls), "%s/hls_pts.mp4", tmp_dir);
    snprintf(concat, sizeof(concat), "%s/concat_pts.mp4", tmp_dir);

    FILE *f = fopen(corrupt, "wb");
    CHECK(f && fwrite("not-an-mp4-file!", 1, 16, f) == 16 && fclose(f) == 0);
    f = fopen(hls, "wb");
    const char *hls_body = "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:1\n#EXTINF:1.0,\n/etc/passwd\n#EXT-X-ENDLIST\n";
    CHECK(f && fwrite(hls_body, 1, strlen(hls_body), f) == strlen(hls_body) && fclose(f) == 0);
    f = fopen(concat, "wb");
    const char *concat_body = "ffconcat version 1.0\nfile '/etc/passwd'\n";
    CHECK(f && fwrite(concat_body, 1, strlen(concat_body), f) == strlen(concat_body) && fclose(f) == 0);
    (void)zonda_unlink_utf8(sym);
    CHECK(frames_test_symlink((const uint8_t *)av_mp4, strlen(av_mp4), (const uint8_t *)sym, strlen(sym)) == 0);

    FramesAvStartPtsRaw pts = { 0 };
    uint8_t err[512] = { 0 };
    int32_t err_no = 0;

    // Traversal, symlink, playlist (HLS/concat), and corrupt inputs must all fail safely.
    CHECK(frames_probe_av_start_pts((const uint8_t *)"../x.mp4", 8, &pts, err, sizeof(err), &err_no) == FRAMES_ERR_PATH_TRAVERSAL);
    CHECK(frames_probe_av_start_pts((const uint8_t *)sym, strlen(sym), &pts, err, sizeof(err), &err_no) == FRAMES_ERR_OPEN_FAILED);
    CHECK(frames_probe_av_start_pts((const uint8_t *)hls, strlen(hls), &pts, err, sizeof(err), &err_no) == FRAMES_ERR_OPEN_FAILED);
    CHECK(frames_probe_av_start_pts((const uint8_t *)concat, strlen(concat), &pts, err, sizeof(err), &err_no) == FRAMES_ERR_OPEN_FAILED);
    CHECK(frames_probe_av_start_pts((const uint8_t *)corrupt, strlen(corrupt), &pts, err, sizeof(err), &err_no) == FRAMES_ERR_OPEN_FAILED);

#if !defined(_WIN32)
    char fifo_path[512];
    snprintf(fifo_path, sizeof(fifo_path), "%s/fifo_pts.mp4", tmp_dir);
    (void)zonda_unlink_utf8(fifo_path);
    CHECK(mkfifo(fifo_path, 0600) == 0);
    CHECK(frames_probe_av_start_pts((const uint8_t *)fifo_path, strlen(fifo_path), &pts, err, sizeof(err), &err_no) == FRAMES_ERR_OPEN_FAILED);
    (void)zonda_unlink_utf8(fifo_path);
#endif

    // Valid A/V MP4 succeeds and populates both video & audio durations.
    CHECK(frames_probe_av_start_pts((const uint8_t *)av_mp4, strlen(av_mp4), &pts, err, sizeof(err), &err_no) == FRAMES_OK);
    CHECK(pts.has_video == 1u && pts.has_audio == 1u);
    CHECK(pts.video_duration_us > 0 && pts.audio_duration_us > 0);

    (void)zonda_unlink_utf8(sym);
    return 0;
}

int main(int argc, char **argv) {
    int rc = test_time_math();
    if (argc >= 3) {
        rc |= test_probe_session_and_yuv(argv[1], argv[2]);
        rc |= test_probe_pts(argv[1], argv[2]);
        rc |= test_concurrent_sessions(argv[2]);
    }
    if (rc == 0) {
        printf("frames_c_test: PASS\n");
    }
    return rc;
}
