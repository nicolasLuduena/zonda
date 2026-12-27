// C23 OS test helpers for `render_check` acceptance tests.
#define _GNU_SOURCE

#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

static char *dup_path(const uint8_t *ptr, size_t len) {
    char *s = malloc(len + 1);
    if (!s) return NULL;
    if (len > 0 && ptr) memcpy(s, ptr, len);
    s[len] = '\0';
    return s;
}

int64_t rcheck_vmrss_kb(void) {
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

int32_t rcheck_set_mtime_ns(const uint8_t *path_ptr, size_t path_len, int64_t ns) {
    char *path = dup_path(path_ptr, path_len);
    if (!path) return -1;
    struct timespec ts[2];
    ts[0].tv_sec = 0;
    ts[0].tv_nsec = UTIME_OMIT;
    ts[1].tv_sec = (time_t)(ns / 1000000000LL);
    ts[1].tv_nsec = (long)(ns % 1000000000LL);
    if (ts[1].tv_nsec < 0) {
        ts[1].tv_sec -= 1;
        ts[1].tv_nsec += 1000000000L;
    }
    int rc = utimensat(AT_FDCWD, path, ts, 0);
    free(path);
    return (rc == 0) ? 0 : -errno;
}

int32_t rcheck_symlink(const uint8_t *target_ptr, size_t target_len, const uint8_t *link_ptr, size_t link_len) {
    char *t = dup_path(target_ptr, target_len);
    char *l = dup_path(link_ptr, link_len);
    if (!t || !l) { free(t); free(l); return -1; }
    int rc = symlink(t, l);
    free(t);
    free(l);
    return (rc == 0) ? 0 : -errno;
}
