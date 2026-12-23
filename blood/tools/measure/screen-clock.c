// Makes weston's displayless backend keep time like a display.
#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <stdint.h>
#include <stdlib.h>
#include <time.h>

// It stamps frames with CLOCK_MONOTONIC_RAW, which Mesa's Vulkan driver misreads by seconds. Real
// displays use CLOCK_MONOTONIC, so leave weston only that one.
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

// Its refreshes come from a timer. When that is more than 1.5 ms late, weston counts all later refreshes
// from the late moment. A display's refreshes stay where they are and one is missed, so move the time
// back to the last of them. Weston also counts afresh whenever a refresh had nothing new to show; a
// display does so at most when it wakes, here after a second.
void weston_output_finish_frame(void *output, const struct timespec *stamp, uint32_t flags) {
    static void (*real)(void *, const struct timespec *, uint32_t);
    static int64_t beat, refresh;
    if (!real) {
        real = dlsym(RTLD_NEXT, "weston_output_finish_frame");
        const char *hz = getenv("ZONDA_SCREEN_HZ"); // unset: weston's own way
        refresh = hz ? 1000000000 / atoi(hz) : 0;
    }
    struct timespec t;
    if (stamp && refresh) {
        int64_t ns = stamp->tv_sec * 1000000000LL + stamp->tv_nsec;
        if (ns - beat > 1000000000) beat = ns;
        beat += (ns - beat) / refresh * refresh;
        t = (struct timespec){ beat / 1000000000, beat % 1000000000 };
        stamp = &t;
    }
    real(output, stamp, flags);
}
