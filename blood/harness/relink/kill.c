// Loaded with LD_PRELOAD into the Blood `media_import`: a SIGKILL at the call number $ZONDA_KILL_AT
// that changes the disk, or none when that is 0. A call that is hit doesn't happen, but a write
// stores half of its bytes first. $ZONDA_KILL_LOG gets a line with the name of every counted call.
// Writes and closes count for regular files only.
#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stdarg.h>
#include <stdatomic.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <unistd.h>

static atomic_int calls;

static void note(const char *name) {
    static atomic_int log_fd = -1;
    const char *path = getenv("ZONDA_KILL_LOG");
    if (!path) return;
    if (log_fd < 0)
        log_fd = (int)syscall(SYS_openat, AT_FDCWD, path, O_WRONLY | O_CREAT | O_APPEND | O_CLOEXEC, 0600);
    char line[32];
    size_t length = strlen(name);
    memcpy(line, name, length);
    line[length] = '\n';
    if (syscall(SYS_write, log_fd, line, length + 1) < 0) _exit(97);
}

// Whether this call is the one to die at.
static int hit(const char *name) {
    note(name);
    const char *at = getenv("ZONDA_KILL_AT");
    return atomic_fetch_add(&calls, 1) + 1 == (at ? atoi(at) : 0);
}

static void die(void) {
    kill(getpid(), SIGKILL);
    for (;;) pause();
}

static void step(const char *name) {
    if (hit(name)) die();
}

static int regular(int fd) {
    struct stat st;
    return fstat(fd, &st) == 0 && S_ISREG(st.st_mode);
}

#define REAL(name) ((__typeof__(&name))dlsym(RTLD_NEXT, #name))

static int open_at(int dir, const char *path, int flags, mode_t mode) {
    if (flags & (O_CREAT | O_TRUNC)) step("create");
    return (int)syscall(SYS_openat, dir, path, flags, mode);
}

#define MODE_OF(flags)                                   \
    mode_t mode = 0;                                     \
    if ((flags) & (O_CREAT | __O_TMPFILE)) {             \
        va_list rest;                                    \
        va_start(rest, flags);                           \
        mode = va_arg(rest, mode_t);                     \
        va_end(rest);                                    \
    }

int open(const char *path, int flags, ...) {
    MODE_OF(flags)
    return open_at(AT_FDCWD, path, flags, mode);
}

int openat(int dir, const char *path, int flags, ...) {
    MODE_OF(flags)
    return open_at(dir, path, flags, mode);
}

ssize_t write(int fd, const void *bytes, size_t length) {
    if (regular(fd) && hit("write")) {
        (void)!syscall(SYS_write, fd, bytes, length / 2);
        die();
    }
    return syscall(SYS_write, fd, bytes, length);
}

int close(int fd) {
    int flags = fcntl(fd, F_GETFL);
    if (flags >= 0 && (flags & O_ACCMODE) != O_RDONLY && regular(fd)) step("close");
    return REAL(close)(fd);
}

int fsync(int fd) {
    step("fsync");
    return REAL(fsync)(fd);
}

int fdatasync(int fd) {
    step("fdatasync");
    return REAL(fdatasync)(fd);
}

int mkdir(const char *path, mode_t mode) {
    step("mkdir");
    return REAL(mkdir)(path, mode);
}

int link(const char *from, const char *to) {
    step("link");
    return REAL(link)(from, to);
}

int unlink(const char *path) {
    step("unlink");
    return REAL(unlink)(path);
}

int rename(const char *from, const char *to) {
    step("rename");
    return REAL(rename)(from, to);
}

int renameat2(int from_dir, const char *from, int to_dir, const char *to, unsigned flags) {
    step("rename");
    return REAL(renameat2)(from_dir, from, to_dir, to, flags);
}

int ioctl(int fd, unsigned long request, ...) {
    va_list rest;
    va_start(rest, request);
    void *arg = va_arg(rest, void *);
    va_end(rest);
    if (request == 0x40049409UL) step("clone");
    return (int)syscall(SYS_ioctl, fd, request, arg);
}
