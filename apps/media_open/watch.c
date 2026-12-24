// For tests: tells whether anything opened a file, and opens one through media_open.h.
#define _GNU_SOURCE
#include "media_open.h"

#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/inotify.h>
#include <sys/stat.h>
#include <unistd.h>

// Watches the file or named pipe at `path`. Negative: it can't.
int32_t media_open_watch(const uint8_t *path, size_t len) {
    char *p = strndup((const char *)path, len);
    int fd = p ? inotify_init1(IN_NONBLOCK | IN_CLOEXEC) : -1;
    if (fd >= 0 && inotify_add_watch(fd, p, IN_OPEN) < 0) {
        close(fd);
        fd = -1;
    }
    free(p);
    return fd;
}

// 1 if the file was opened since the watch began, else 0. Ends the watch.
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

// Opens `path` as every package does. 0, or negative with the reason in `err`.
int32_t media_open_try(const uint8_t *path, size_t len, char *err, size_t cap) {
    char *p = strndup((const char *)path, len);
    if (!p) return -1;
    AVFormatContext *ctx = NULL;
    int r = media_open(&ctx, p, err, cap);
    avformat_close_input(&ctx);
    free(p);
    return r;
}

// How many names on the list are not the name of a format that FFmpeg reads.
int32_t media_open_unknown_formats(void) {
    char list[] = MEDIA_OPEN_FORMATS;
    int32_t n = 0;
    for (char *rest = list, *name; (name = strsep(&rest, ","));) n += !av_find_input_format(name);
    return n;
}
