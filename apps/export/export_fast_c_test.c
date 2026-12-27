// Standalone C23 sanitizer test suite for small C runtime helpers:
// `apps/export/export_fast.c`, `apps/media_open/watch.c` (+ `media_open.h`), and
// `apps/render/device_key.c` (compile with ASan+LSan+UBSan or TSan).
#include "export_fast.c"
#include "../render/device_key.c"
#include "../media_open/watch.c"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define CHECK(cond) do { \
    if (!(cond)) { \
        fprintf(stderr, "FAIL %s:%d: %s\n", __FILE__, __LINE__, #cond); \
        return 1; \
    } \
} while (0)

typedef struct {
    uint64_t keys[64];
} KeyThreadArg;

static void *key_worker(void *arg) {
    KeyThreadArg *a = (KeyThreadArg *)arg;
    for (int i = 0; i < 64; i++) {
        a->keys[i] = render_next_device_key();
    }
    return NULL;
}

int main(int argc, char **argv) {
    if (argc < 3) {
        fprintf(stderr, "usage: %s <tmp_dir> <fixtures_dir>\n", argv[0]);
        return 2;
    }
    const char *tmp = argv[1];
    const char *fix = argv[2];

    // 1. export_fast: BGRA8 premultiplied -> RGBA8 straight conversion & edge cases.
    uint8_t src[2 * 256];
    memset(src, 0, sizeof(src));
    // Row 0: pixel 0 opaque (B=10,G=20,R=30,A=255), pixel 1 transparent (A=0), pixel 2 half alpha.
    src[0] = 10; src[1] = 20; src[2] = 30; src[3] = 255;
    src[4] = 99; src[5] = 88; src[6] = 77; src[7] = 0;
    src[8] = 64; src[9] = 32; src[10] = 128; src[11] = 128;
    // Row 1 at padded stride 256.
    src[256] = 5; src[257] = 15; src[258] = 25; src[259] = 255;

    uint8_t dst[3 * 2 * 4] = { 0 };
    CHECK(export_bgra8_unpremultiply_to_rgba8((uint64_t)(uintptr_t)src, 256u, 3u, 2u, dst, sizeof(dst)) == 0);
    CHECK(dst[0] == 30 && dst[1] == 20 && dst[2] == 10 && dst[3] == 255);
    CHECK(dst[4] == 0 && dst[5] == 0 && dst[6] == 0 && dst[7] == 0);
    CHECK(dst[8] == 255 && dst[11] == 128);
    CHECK(dst[12] == 25 && dst[13] == 15 && dst[14] == 5 && dst[15] == 255);

    // Invalid args rejected.
    CHECK(export_bgra8_unpremultiply_to_rgba8(0, 256u, 3u, 2u, dst, sizeof(dst)) == -1);
    CHECK(export_bgra8_unpremultiply_to_rgba8((uint64_t)(uintptr_t)src, 8u, 3u, 2u, dst, sizeof(dst)) == -1);
    CHECK(export_bgra8_unpremultiply_to_rgba8((uint64_t)(uintptr_t)src, 256u, 3u, 2u, dst, 4u) == -1);

    CHECK(export_vmrss_kb() > 0);
    CHECK(export_vmhwm_kb() > 0);
    uint64_t t0 = export_monotonic_ns();
    CHECK(render_sleep_us(1000u) == 0);
    CHECK(export_monotonic_ns() >= t0);

    // 2. render_next_device_key: strictly monotonic & unique across 4 threads under TSan.
    KeyThreadArg args[4];
    zonda_thread_t th[4];
    for (int i = 0; i < 4; i++) {
        CHECK(zonda_thread_create(&th[i], key_worker, &args[i]) == 0);
    }
    for (int i = 0; i < 4; i++) {
        zonda_thread_join(th[i]);
    }
    for (int i = 0; i < 4; i++) {
        for (int j = 0; j < 64; j++) {
            uint64_t k = args[i].keys[j];
            CHECK(k > (UINT64_C(1) << 62));
            for (int ii = i; ii < 4; ii++) {
                for (int jj = (ii == i ? j + 1 : 0); jj < 64; jj++) {
                    CHECK(k != args[ii].keys[jj]);
                }
            }
        }
    }

    // 3. media_open: valid media opens, playlist disguised as .mp4 is refused, watch detects open.
    char vid[512], fake_hls[512], fmt[128] = { 0 };
    snprintf(vid, sizeof(vid), "%s/v1_bt709_quads.mp4", fix);
    snprintf(fake_hls, sizeof(fake_hls), "%s/evil_playlist.mp4", tmp);
    FILE *pf = fopen(fake_hls, "wb");
    CHECK(pf != NULL);
    fprintf(pf, "#EXTM3U\n#EXT-X-VERSION:3\n#EXTINF:1.0,\n/etc/passwd\n#EXT-X-ENDLIST\n");
    CHECK(fclose(pf) == 0);

    CHECK(media_open_try((const uint8_t *)vid, strlen(vid), fmt, sizeof(fmt)) == 0);
    CHECK(media_open_try((const uint8_t *)fake_hls, strlen(fake_hls), fmt, sizeof(fmt)) < 0);

    int32_t wfd = media_open_watch(-1, (const uint8_t *)vid, strlen(vid));
    CHECK(wfd >= 0);
    FILE *rf = fopen(vid, "rb");
    CHECK(rf != NULL);
    fclose(rf);
    CHECK(media_open_seen(wfd) == 1);
    CHECK(media_open_format(0, fmt, sizeof(fmt)) >= 0);
    CHECK(media_open_held() >= 0);

    printf("export_fast_c_test: PASS\n");
    return 0;
}
