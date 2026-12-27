// Standalone C23 regression test for `apps/encode/encode.c`
// (compiled with -fsanitize=address,undefined).
#define _GNU_SOURCE
#include "../platform_compat.h"

#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

static int g_fail_realpath_on_call = 0;
static int g_realpath_calls = 0;
static int g_realpath_errno = EACCES;

static char *test_realpath_hook(const char *path) {
    g_realpath_calls++;
    if (g_fail_realpath_on_call > 0 && g_realpath_calls == g_fail_realpath_on_call) {
        errno = g_realpath_errno;
        return NULL;
    }
    return zonda_realpath_utf8(path);
}

#define zonda_realpath_utf8 test_realpath_hook
#include "encode.c"
#undef zonda_realpath_utf8

#define CHECK(cond) do { \
    if (!(cond)) { \
        fprintf(stderr, "FAIL %s:%d: %s\n", __FILE__, __LINE__, #cond); \
        return 1; \
    } \
} while (0)

int main(void) {
    char tmpl[] = "/tmp/zonda_enc_c_test_XXXXXX";
    char *dir = mkdtemp(tmpl);
    CHECK(dir != NULL);

    char out_dir[512];
    snprintf(out_dir, sizeof(out_dir), "%s/out", dir);
    CHECK(mkdir(out_dir, 0700) == 0);

    // Trigger realpath failure specifically on the second canonicalization of output_dir
    // (after mkdir_p), with a nested rel_out so parent_dir != output_dir.
    g_realpath_calls = 0;
    g_fail_realpath_on_call = 2;
    g_realpath_errno = EACCES;

    const char *rel_out = "nested/clip.mp4";
    uint64_t handle = 0;
    uint8_t ebuf[512];
    memset(ebuf, 0, sizeof(ebuf));
    int32_t out_errno = 0;

    int32_t rc = encode_open_in_dir(
        (const uint8_t *)out_dir, strlen(out_dir),
        (const uint8_t *)rel_out, strlen(rel_out),
        64, 64, 30, 1, 2, 23,
        0, 0, 0,
        &handle,
        ebuf, sizeof(ebuf),
        &out_errno
    );

    CHECK(rc == ENCODE_ERR_IO);
    CHECK(out_errno == EACCES);
    CHECK(strcmp((const char *)ebuf, out_dir) == 0);
    CHECK(handle == 0);

    rmdir(out_dir);
    rmdir(dir);
    printf("encode_c_test: PASS\n");
    return 0;
}
