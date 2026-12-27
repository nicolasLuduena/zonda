// For tests: tells whether anything opened a file, and opens one through media_open.h.
#include "../platform_compat.h"
#include "media_open.h"

#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#if defined(__linux__)
#include <malloc.h>
#include <sys/inotify.h>
#include <sys/stat.h>
#include <unistd.h>
#elif defined(__APPLE__)
#include <fcntl.h>
#include <malloc/malloc.h>
#include <sys/event.h>
#include <sys/stat.h>
#include <unistd.h>
#endif

#if defined(__linux__)

// Adds the file or named pipe at `path` to the watch `fd`, or starts one when that is -1. Negative: it can't.
int32_t media_open_watch(int32_t fd, const uint8_t *path, size_t len) {
    char *p = zonda_strndup((const char *)path, len);
    bool created = false;
    if (fd < 0) {
        fd = inotify_init1(IN_NONBLOCK | IN_CLOEXEC);
        created = (fd >= 0);
    }
    int r = p && fd >= 0 ? inotify_add_watch(fd, p, IN_OPEN) : -1;
    free(p);
    if (r < 0) {
        if (created) close(fd);
        return -1;
    }
    return fd;
}

// 1 if one of the files was opened since the watch began, else 0. Ends the watch.
int32_t media_open_seen(int32_t fd) {
    char events[4096];
    ssize_t n = read(fd, events, sizeof(events));
    close(fd);
    return n > 0;
}

int32_t media_open_mkfifo(const uint8_t *path, size_t len) {
    char *p = zonda_strndup((const char *)path, len);
    int r = p ? mkfifo(p, 0600) : -1;
    free(p);
    return r;
}

// How many bytes this program has from malloc.
int64_t media_open_held(void) {
    struct mallinfo2 m = mallinfo2();
    return (int64_t)(m.uordblks + m.hblkhd);
}

#elif defined(__APPLE__)

#define MAC_WATCH_SLOTS 32
#define MAC_WATCH_FILES 8

typedef struct {
    bool active;
    int kq;
    int count;
    int fds[MAC_WATCH_FILES];
    struct timespec atime[MAC_WATCH_FILES];
} MacWatchSlot;

static zonda_mutex_t g_mac_watch_mu = ZONDA_MUTEX_INIT;
static MacWatchSlot g_mac_watches[MAC_WATCH_SLOTS];

int32_t media_open_watch(int32_t handle, const uint8_t *path, size_t len) {
    char *p = zonda_strndup((const char *)path, len);
    if (!p) return -1;
    // O_EVTONLY opens the vnode without blocking on FIFOs and without updating atime.
    int vfd = open(p, O_EVTONLY | O_CLOEXEC);
    free(p);
    if (vfd < 0) return -1;

    struct stat st;
    if (fstat(vfd, &st) != 0) {
        close(vfd);
        return -1;
    }

    zonda_mutex_lock(&g_mac_watch_mu);
    int slot_idx = handle;
    if (slot_idx < 0) {
        for (int i = 0; i < MAC_WATCH_SLOTS; i++) {
            if (!g_mac_watches[i].active) {
                int kq = kqueue();
                if (kq < 0) {
                    zonda_mutex_unlock(&g_mac_watch_mu);
                    close(vfd);
                    return -1;
                }
                g_mac_watches[i].active = true;
                g_mac_watches[i].kq = kq;
                g_mac_watches[i].count = 0;
                slot_idx = i;
                break;
            }
        }
    }
    if (slot_idx < 0 || slot_idx >= MAC_WATCH_SLOTS || !g_mac_watches[slot_idx].active ||
        g_mac_watches[slot_idx].count >= MAC_WATCH_FILES) {
        zonda_mutex_unlock(&g_mac_watch_mu);
        close(vfd);
        return -1;
    }

    MacWatchSlot *slot = &g_mac_watches[slot_idx];
    struct kevent ev;
    EV_SET(&ev, (uintptr_t)vfd, EVFILT_VNODE, EV_ADD | EV_CLEAR,
           NOTE_WRITE | NOTE_ATTRIB | NOTE_EXTEND | NOTE_DELETE | NOTE_RENAME, 0, NULL);
    (void)kevent(slot->kq, &ev, 1, NULL, 0, NULL);
    slot->fds[slot->count] = vfd;
    slot->atime[slot->count] = st.st_atimespec;
    slot->count++;
    zonda_mutex_unlock(&g_mac_watch_mu);
    return (int32_t)slot_idx;
}

int32_t media_open_seen(int32_t handle) {
    if (handle < 0 || handle >= MAC_WATCH_SLOTS) return 0;
    zonda_mutex_lock(&g_mac_watch_mu);
    MacWatchSlot *slot = &g_mac_watches[handle];
    if (!slot->active) {
        zonda_mutex_unlock(&g_mac_watch_mu);
        return 0;
    }
    int seen = 0;
    struct kevent out_ev;
    struct timespec zero_ts = { 0, 0 };
    if (kevent(slot->kq, NULL, 0, &out_ev, 1, &zero_ts) > 0) {
        seen = 1;
    }
    for (int i = 0; i < slot->count; i++) {
        struct stat st;
        if (fstat(slot->fds[i], &st) == 0) {
            if (st.st_atimespec.tv_sec != slot->atime[i].tv_sec ||
                st.st_atimespec.tv_nsec != slot->atime[i].tv_nsec) {
                seen = 1;
            }
        }
        close(slot->fds[i]);
    }
    close(slot->kq);
    slot->active = false;
    slot->kq = -1;
    slot->count = 0;
    zonda_mutex_unlock(&g_mac_watch_mu);
    return seen;
}

int32_t media_open_mkfifo(const uint8_t *path, size_t len) {
    char *p = zonda_strndup((const char *)path, len);
    int r = p ? mkfifo(p, 0600) : -1;
    free(p);
    return r;
}

int64_t media_open_held(void) {
    malloc_statistics_t stats = { 0 };
    malloc_zone_statistics(NULL, &stats);
    return (int64_t)stats.size_in_use;
}

#elif defined(_WIN32)

// Windows does not have Linux inotify IN_OPEN or filesystem mkfifo; provide safe stubs.
int32_t media_open_watch(int32_t fd, const uint8_t *path, size_t len) {
    (void)fd;
    (void)path;
    (void)len;
    errno = ENOSYS;
    return -1;
}

int32_t media_open_seen(int32_t fd) {
    (void)fd;
    return 0;
}

int32_t media_open_mkfifo(const uint8_t *path, size_t len) {
    (void)path;
    (void)len;
    errno = ENOSYS;
    return -1;
}

int64_t media_open_held(void) {
    PROCESS_MEMORY_COUNTERS pmc;
    if (GetProcessMemoryInfo(GetCurrentProcess(), &pmc, sizeof(pmc))) {
        return (int64_t)pmc.WorkingSetSize;
    }
    return 0;
}

#endif

// Opens `path` as every package does. 0 with the format's name in `text`, or negative with the reason.
int32_t media_open_try(const uint8_t *path, size_t len, char *text, size_t cap) {
    char *p = zonda_strndup((const char *)path, len);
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
