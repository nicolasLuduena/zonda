// Loaded with LD_PRELOAD into the programs a scenario runs, so that both sides write the same
// timestamps and nobody has to ignore them. The wall clock is the whole second written in the file
// $ZONDA_HARNESS_CLOCK, which the driver moves forward before every step. The monotonic clock,
// which timeouts use, stays real.
#define _GNU_SOURCE
#include <fcntl.h>
#include <stdlib.h>
#include <sys/syscall.h>
#include <sys/time.h>
#include <time.h>
#include <unistd.h>

static time_t frozen(void) {
    const char *path = getenv("ZONDA_HARNESS_CLOCK");
    int fd = path ? open(path, O_RDONLY | O_CLOEXEC) : -1;
    char text[32] = {0};
    ssize_t length = fd < 0 ? -1 : read(fd, text, sizeof text - 1);
    if (fd >= 0) close(fd);
    if (length <= 0) {
        static const char why[] = "clock.c: ZONDA_HARNESS_CLOCK is not readable\n";
        (void)!write(2, why, sizeof why - 1);
        _exit(97);
    }
    return (time_t)atoll(text);
}

int clock_gettime(clockid_t id, struct timespec *out) {
    if (id != CLOCK_REALTIME && id != CLOCK_REALTIME_COARSE)
        return (int)syscall(SYS_clock_gettime, id, out);
    out->tv_sec = frozen();
    out->tv_nsec = 0;
    return 0;
}

int gettimeofday(struct timeval *restrict out, void *restrict zone) {
    (void)zone;
    out->tv_sec = frozen();
    out->tv_usec = 0;
    return 0;
}

time_t time(time_t *out) {
    time_t now = frozen();
    if (out) *out = now;
    return now;
}
