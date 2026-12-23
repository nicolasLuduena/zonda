// weston's displayless backend stamps frames with CLOCK_MONOTONIC_RAW, which Mesa's Vulkan driver
// misreads by seconds. Real displays use CLOCK_MONOTONIC, so leave weston only that one.
#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <time.h>
static int refused(clockid_t c) { return c == CLOCK_MONOTONIC_RAW || c == CLOCK_MONOTONIC_COARSE; }
int clock_gettime(clockid_t c, struct timespec *t) {
    if (refused(c)) { errno = EINVAL; return -1; }
    static int (*real)(clockid_t, struct timespec *);
    if (!real) real = dlsym(RTLD_NEXT, "clock_gettime");
    return real(c, t);
}
int clock_getres(clockid_t c, struct timespec *t) {
    if (refused(c)) { errno = EINVAL; return -1; }
    static int (*real)(clockid_t, struct timespec *);
    if (!real) real = dlsym(RTLD_NEXT, "clock_getres");
    return real(c, t);
}
