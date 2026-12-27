// Standalone C23 sanitizer test suite for `encode.c` (compile with ASan+LSan+UBSan or TSan).
// Exercises project/dir H.264+AAC MP4 encoding, staged temp files, early destroy cleanup,
// adversarial dimension/path checks, and concurrent multi-threaded encoding.
#include "encode.c"

#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define CHECK(cond) do { \
    if (!(cond)) { \
        fprintf(stderr, "FAIL %s:%d: %s\n", __FILE__, __LINE__, #cond); \
        return 1; \
    } \
} while (0)

static int encode_clip(const char *dir, const char *rel, uint32_t w, uint32_t h, uint32_t frames, bool with_audio) {
    uint64_t handle = 0;
    uint8_t err[512] = { 0 };
    int32_t err_no = 0;

    int32_t rc = encode_open_in_dir(
        (const uint8_t *)dir, strlen(dir),
        (const uint8_t *)rel, strlen(rel),
        w, h, 30u, 1u, frames, 23u,
        with_audio ? 1u : 0u, 48000u, 128000u,
        &handle, err, sizeof(err), &err_no
    );
    if (rc != ENCODE_OK || handle == 0) {
        fprintf(stderr, "encode_open_in_dir failed rc=%d err=%s\n", rc, (char *)err);
        return 1;
    }

    size_t rgba_len = (size_t)w * h * 4u;
    uint8_t *rgba = malloc(rgba_len);
    if (!rgba) { encode_destroy(handle); return 1; }

    for (uint32_t f = 0; f < frames; f++) {
        for (size_t i = 0; i < (size_t)w * h; i++) {
            rgba[i * 4 + 0] = (uint8_t)((f * 17u + i) & 0xffu);
            rgba[i * 4 + 1] = (uint8_t)((f * 31u) & 0xffu);
            rgba[i * 4 + 2] = 120u;
            rgba[i * 4 + 3] = 255u;
        }
        rc = encode_frame_rgba(handle, rgba, rgba_len, f, err, sizeof(err));
        if (rc != ENCODE_OK) {
            fprintf(stderr, "encode_frame_rgba failed rc=%d err=%s\n", rc, (char *)err);
            free(rgba);
            encode_destroy(handle);
            return 1;
        }
    }
    free(rgba);

    if (with_audio) {
        // 48000 / 30 * frames stereo samples.
        size_t sample_frames = (size_t)(48000u / 30u) * frames;
        float *pcm = malloc(sample_frames * 2u * sizeof(float));
        if (!pcm) { encode_destroy(handle); return 1; }
        for (size_t i = 0; i < sample_frames; i++) {
            float v = 0.25f * sinf(6.2831853f * 440.0f * (float)i / 48000.0f);
            pcm[i * 2 + 0] = v;
            pcm[i * 2 + 1] = v;
        }
        rc = encode_audio_pcm_f32(handle, pcm, sample_frames * 2u, err, sizeof(err));
        free(pcm);
        if (rc != ENCODE_OK) {
            fprintf(stderr, "encode_audio_pcm_f32 failed rc=%d err=%s\n", rc, (char *)err);
            encode_destroy(handle);
            return 1;
        }
    }

    rc = encode_finish(handle, err, sizeof(err), &err_no);
    if (rc != ENCODE_OK) {
        fprintf(stderr, "encode_finish failed rc=%d err=%s\n", rc, (char *)err);
        encode_destroy(handle);
        return 1;
    }

    uint8_t out_path[512] = { 0 }, enc_name[128] = { 0 }, aud_name[128] = { 0 };
    CHECK(encode_get_output_path(handle, out_path, sizeof(out_path)) > 0);
    CHECK(encode_get_encoder_name(handle, enc_name, sizeof(enc_name)) > 0);
    if (with_audio) {
        CHECK(encode_get_audio_encoder_name(handle, aud_name, sizeof(aud_name)) > 0);
        CHECK(encode_get_audio_samples_encoded(handle) > 0);
    }
    encode_destroy(handle);
    return 0;
}

typedef struct {
    const char *dir;
    int id;
    int rc;
} EncodeThreadArg;

static void *encode_worker(void *arg) {
    EncodeThreadArg *a = (EncodeThreadArg *)arg;
    char rel[64];
    snprintf(rel, sizeof(rel), "mt_%d.mp4", a->id);
    a->rc = encode_clip(a->dir, rel, 64u, 64u, 6u, (a->id % 2) == 0);
    return NULL;
}

int main(int argc, char **argv) {
    if (argc < 2) {
        fprintf(stderr, "usage: %s <tmp_dir>\n", argv[0]);
        return 2;
    }
    const char *dir = argv[1];
    uint8_t err[512] = { 0 };
    int32_t err_no = 0;
    uint64_t handle = 0;

    // 1. Adversarial / invalid inputs (including verifying invalid dims do NOT create orphan dirs).
    CHECK(encode_open_in_dir((const uint8_t *)dir, strlen(dir), (const uint8_t *)"../escape.mp4", 13, 64, 64, 30, 1, 1, 23, 0, 48000, 128000, &handle, err, sizeof(err), &err_no) == ENCODE_ERR_PATH_TRAVERSAL);
    CHECK(encode_open_in_dir((const uint8_t *)dir, strlen(dir), (const uint8_t *)"orphan_odd/odd.mp4", 18, 63, 64, 30, 1, 1, 23, 0, 48000, 128000, &handle, err, sizeof(err), &err_no) == ENCODE_ERR_ENCODE_FAILED);
    char orphan_dir[512];
    snprintf(orphan_dir, sizeof(orphan_dir), "%s/orphan_odd", dir);
    zonda_file_id orphan_st;
    CHECK(zonda_stat_utf8(orphan_dir, &orphan_st) != 0);
    CHECK(encode_open_in_dir((const uint8_t *)dir, strlen(dir), (const uint8_t *)"zero.mp4", 8, 0, 64, 30, 1, 1, 23, 0, 48000, 128000, &handle, err, sizeof(err), &err_no) == ENCODE_ERR_ENCODE_FAILED);
    CHECK(encode_open_in_dir((const uint8_t *)dir, strlen(dir), (const uint8_t *)"huge.mp4", 8, 20000, 64, 30, 1, 1, 23, 0, 48000, 128000, &handle, err, sizeof(err), &err_no) == ENCODE_ERR_ENCODE_FAILED);
    CHECK(encode_frame_rgba(0, NULL, 0, 0, err, sizeof(err)) != ENCODE_OK);
    CHECK(encode_finish(0, err, sizeof(err), &err_no) != ENCODE_OK);
    encode_destroy(0);

    // 2. Staged temp file creation.
    char staged[512];
    snprintf(staged, sizeof(staged), "%s/staged.tmp", dir);
    CHECK(encode_create_staged_temp_file_at((const uint8_t *)staged, strlen(staged), err, sizeof(err), &err_no) == ENCODE_OK);
    CHECK(encode_create_staged_temp_file_at((const uint8_t *)staged, strlen(staged), err, sizeof(err), &err_no) == ENCODE_ERR_IO_EXISTS);
    (void)zonda_unlink_utf8(staged);

    // 3. Project export path (`exports/clip.mp4`) + NULL buffer pointer guards.
    char exports_dir[512];
    snprintf(exports_dir, sizeof(exports_dir), "%s/exports", dir);
    (void)zonda_mkdir_utf8(exports_dir, 0755u);
    CHECK(encode_open_project((const uint8_t *)dir, strlen(dir), (const uint8_t *)"exports/proj_av.mp4", 19, 64, 64, 30, 1, 5, 23, 1, 48000, 128000, &handle, err, sizeof(err), &err_no) == ENCODE_OK);
    uint8_t *rgba = calloc(64u * 64u * 4u, 1);
    CHECK(rgba != NULL);
    // Deliberate wrong buffer length check.
    CHECK(encode_frame_rgba(handle, rgba, 16, 0, err, sizeof(err)) != ENCODE_OK);
    // Early destroy without encode_finish must release all FFmpeg & temp resources cleanly.
    encode_destroy(handle);
    free(rgba);

    // NULL rgba_ptr with matching byte length must fail cleanly without UB.
    CHECK(encode_open_project((const uint8_t *)dir, strlen(dir), (const uint8_t *)"exports/null_rgba.mp4", 21, 64, 64, 30, 1, 2, 23, 1, 48000, 128000, &handle, err, sizeof(err), &err_no) == ENCODE_OK);
    CHECK(encode_frame_rgba(handle, NULL, 64u * 64u * 4u, 0, err, sizeof(err)) == ENCODE_ERR_ENCODE_FAILED);
    encode_destroy(handle);

    // NULL samples_ptr with non-zero length must fail cleanly without UB.
    CHECK(encode_open_project((const uint8_t *)dir, strlen(dir), (const uint8_t *)"exports/null_pcm.mp4", 20, 64, 64, 30, 1, 2, 23, 1, 48000, 128000, &handle, err, sizeof(err), &err_no) == ENCODE_OK);
    CHECK(encode_audio_pcm_f32(handle, NULL, 4u, err, sizeof(err)) == ENCODE_ERR_ENCODE_FAILED);
    encode_destroy(handle);

    // 4. Full video-only and video+audio encodes.
    CHECK(encode_clip(dir, "video_only.mp4", 64u, 64u, 8u, false) == 0);
    CHECK(encode_clip(dir, "video_audio.mp4", 64u, 64u, 8u, true) == 0);

    // 5. Concurrent multi-threaded encodes (validates thread-safe init & temp naming under TSan).
    EncodeThreadArg args[4];
    zonda_thread_t threads[4];
    for (int i = 0; i < 4; i++) {
        args[i] = (EncodeThreadArg){ .dir = dir, .id = i, .rc = 1 };
        CHECK(zonda_thread_create(&threads[i], encode_worker, &args[i]) == 0);
    }
    for (int i = 0; i < 4; i++) {
        zonda_thread_join(threads[i]);
        CHECK(args[i].rc == 0);
    }

    printf("encode_c_test: PASS\n");
    return 0;
}
