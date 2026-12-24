// For tests: tells whether anything opened a file, and opens one through media_open.h.
#define _GNU_SOURCE
#include "media_open.h"

#include <malloc.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/inotify.h>
#include <unistd.h>

// Adds the file or named pipe at `path` to the watch `fd`, or starts one when that is -1. Negative: it can't.
int32_t media_open_watch(int32_t fd, const uint8_t *path, size_t len) {
    char *p = strndup((const char *)path, len);
    if (fd < 0) fd = inotify_init1(IN_NONBLOCK | IN_CLOEXEC);
    int r = p && fd >= 0 ? inotify_add_watch(fd, p, IN_OPEN) : -1;
    free(p);
    return r < 0 ? -1 : fd;
}

// 1 if one of the files was opened since the watch began, else 0. Ends the watch.
int32_t media_open_seen(int32_t fd) {
    char events[4096];
    ssize_t n = read(fd, events, sizeof(events));
    close(fd);
    return n > 0;
}

int32_t media_open_mkfifo(const uint8_t *path, size_t len) {
    char *p = strndup((const char *)path, len);
    int r = p ? mkfifo(p, 0600) : -1;
    free(p);
    return r;
}

// Opens `path` as every package does. 0 with the format's name in `text`, or negative with the reason.
int32_t media_open_try(const uint8_t *path, size_t len, char *text, size_t cap) {
    char *p = strndup((const char *)path, len);
    if (!p) return -1;
    AVFormatContext *ctx = NULL;
    int r = media_open(&ctx, p, text, cap);
    if (r >= 0) snprintf(text, cap, "%s", ctx->iformat->name);
    avformat_close_input(&ctx);
    free(p);
    return r < 0 ? r : 0;
}

// The name of the `i`th format that FFmpeg reads. 1: media_open opens it, 0: it doesn't, -1: no such `i`.
int32_t media_open_format(int32_t i, char *name, size_t cap) {
    void *at = NULL;
    const AVInputFormat *f;
    while ((f = av_demuxer_iterate(&at)) && i-- > 0) {}
    if (!f) return -1;
    snprintf(name, cap, "%s", f->name);
    return av_match_list(f->name, MEDIA_OPEN_FORMATS, ',') > 0;
}

// How many bytes this program has from malloc.
int64_t media_open_held(void) {
    struct mallinfo2 m = mallinfo2();
    return (int64_t)(m.uordblks + m.hblkhd);
}
