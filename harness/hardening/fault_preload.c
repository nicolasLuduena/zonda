// Deterministic LD_PRELOAD syscall fault-injection library for `harness/hardening/`.
// Intercepts libc mutating filesystem operations scoped strictly to `ZONDA_FAULT_SCOPE_DIR`
// once `ZONDA_FAULT_ARM_FILE` exists (if configured), enabling reproducible SIGKILL and ENOSPC
// testing at exact syscall boundaries without modifying `zondad`.
#define _GNU_SOURCE

#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <pthread.h>
#include <signal.h>
#include <stdarg.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

static char g_scope_dir[PATH_MAX];
static size_t g_scope_len = 0;
static char g_arm_file[PATH_MAX];
static char g_log_path[PATH_MAX];
static bool g_enabled = false;
static bool g_half_write = false;
static int64_t g_kill_at = 0;
static int64_t g_enospc_at = 0;
static atomic_int_fast64_t g_counter = 0;
static pthread_mutex_t g_log_mu = PTHREAD_MUTEX_INITIALIZER;
static int g_log_fd = -1;
static __thread int t_in_hook = 0;

static int (*real_open)(const char *, int, ...) = NULL;
static int (*real_open64)(const char *, int, ...) = NULL;
static int (*real_openat)(int, const char *, int, ...) = NULL;
static ssize_t (*real_write)(int, const void *, size_t) = NULL;
static ssize_t (*real_pwrite)(int, const void *, size_t, off_t) = NULL;
static ssize_t (*real_pwrite64)(int, const void *, size_t, off64_t) = NULL;
static int (*real_fsync)(int) = NULL;
static int (*real_fdatasync)(int) = NULL;
static int (*real_rename)(const char *, const char *) = NULL;
static int (*real_renameat)(int, const char *, int, const char *) = NULL;
static int (*real_renameat2)(int, const char *, int, const char *, unsigned int) = NULL;
static int (*real_link)(const char *, const char *) = NULL;
static int (*real_linkat)(int, const char *, int, const char *, int) = NULL;
static int (*real_unlink)(const char *) = NULL;
static int (*real_unlinkat)(int, const char *, int) = NULL;
static int (*real_ftruncate)(int, off_t) = NULL;
static int (*real_truncate)(const char *, off_t) = NULL;
static int (*real_mkdir)(const char *, mode_t) = NULL;
static int (*real_mkdirat)(int, const char *, mode_t) = NULL;

static void resolve_reals(void) {
    if (!real_open) real_open = dlsym(RTLD_NEXT, "open");
    if (!real_open64) real_open64 = dlsym(RTLD_NEXT, "open64");
    if (!real_openat) real_openat = dlsym(RTLD_NEXT, "openat");
    if (!real_write) real_write = dlsym(RTLD_NEXT, "write");
    if (!real_pwrite) real_pwrite = dlsym(RTLD_NEXT, "pwrite");
    if (!real_pwrite64) real_pwrite64 = dlsym(RTLD_NEXT, "pwrite64");
    if (!real_fsync) real_fsync = dlsym(RTLD_NEXT, "fsync");
    if (!real_fdatasync) real_fdatasync = dlsym(RTLD_NEXT, "fdatasync");
    if (!real_rename) real_rename = dlsym(RTLD_NEXT, "rename");
    if (!real_renameat) real_renameat = dlsym(RTLD_NEXT, "renameat");
    if (!real_renameat2) real_renameat2 = dlsym(RTLD_NEXT, "renameat2");
    if (!real_link) real_link = dlsym(RTLD_NEXT, "link");
    if (!real_linkat) real_linkat = dlsym(RTLD_NEXT, "linkat");
    if (!real_unlink) real_unlink = dlsym(RTLD_NEXT, "unlink");
    if (!real_unlinkat) real_unlinkat = dlsym(RTLD_NEXT, "unlinkat");
    if (!real_ftruncate) real_ftruncate = dlsym(RTLD_NEXT, "ftruncate");
    if (!real_truncate) real_truncate = dlsym(RTLD_NEXT, "truncate");
    if (!real_mkdir) real_mkdir = dlsym(RTLD_NEXT, "mkdir");
    if (!real_mkdirat) real_mkdirat = dlsym(RTLD_NEXT, "mkdirat");
}

__attribute__((constructor))
static void fault_init(void) {
    resolve_reals();
    const char *want_exe = getenv("ZONDA_FAULT_EXE");
    if (want_exe && want_exe[0] != '\0') {
        char self_exe[PATH_MAX];
        ssize_t n = readlink("/proc/self/exe", self_exe, sizeof(self_exe) - 1);
        if (n <= 0) return;
        self_exe[n] = '\0';
        if (strcmp(self_exe, want_exe) != 0) return;
    }
    const char *scope = getenv("ZONDA_FAULT_SCOPE_DIR");
    if (!scope || scope[0] == '\0') return;
    size_t slen = strlen(scope);
    while (slen > 1 && scope[slen - 1] == '/') slen--;
    if (slen >= sizeof(g_scope_dir)) return;
    memcpy(g_scope_dir, scope, slen);
    g_scope_dir[slen] = '\0';
    g_scope_len = slen;

    const char *arm = getenv("ZONDA_FAULT_ARM_FILE");
    if (arm && strlen(arm) < sizeof(g_arm_file)) strcpy(g_arm_file, arm);
    const char *logp = getenv("ZONDA_FAULT_LOG");
    if (logp && strlen(logp) < sizeof(g_log_path)) strcpy(g_log_path, logp);
    const char *kill_s = getenv("ZONDA_FAULT_KILL_AT");
    if (kill_s && kill_s[0] != '\0') g_kill_at = strtoll(kill_s, NULL, 10);
    const char *enospc_s = getenv("ZONDA_FAULT_ENOSPC_AT");
    if (enospc_s && enospc_s[0] != '\0') g_enospc_at = strtoll(enospc_s, NULL, 10);
    const char *half_s = getenv("ZONDA_FAULT_HALF_WRITE");
    if (half_s && strcmp(half_s, "1") == 0) g_half_write = true;
    g_enabled = true;
}

static bool is_in_scope(const char *path) {
    if (!path || !g_enabled || g_scope_len == 0) return false;
    if (strncmp(path, g_scope_dir, g_scope_len) != 0) return false;
    char next = path[g_scope_len];
    return next == '\0' || next == '/';
}

static bool resolve_fd_path(int fd, char *out, size_t cap) {
    if (fd < 0 || !out || cap < 2) return false;
    char proc_path[64];
    snprintf(proc_path, sizeof(proc_path), "/proc/self/fd/%d", fd);
    ssize_t n = readlink(proc_path, out, cap - 1);
    if (n <= 0) return false;
    out[n] = '\0';
    // Strip Linux " (deleted)" suffix if unlinked while open.
    const char *del = " (deleted)";
    size_t dlen = strlen(del);
    if ((size_t)n > dlen && strcmp(out + n - dlen, del) == 0) {
        out[n - dlen] = '\0';
    }
    return true;
}

static bool resolve_dirfd_path(int dirfd, const char *path, char *out, size_t cap) {
    if (!path || !out || cap < 2) return false;
    if (path[0] == '/') {
        if (strlen(path) >= cap) return false;
        strcpy(out, path);
        return true;
    }
    char base[PATH_MAX];
    if (dirfd == AT_FDCWD) {
        if (!getcwd(base, sizeof(base))) return false;
    } else {
        if (!resolve_fd_path(dirfd, base, sizeof(base))) return false;
    }
    int n = snprintf(out, cap, "%s/%s", base, path);
    return n > 0 && (size_t)n < cap;
}

static bool is_armed(void) {
    if (!g_enabled) return false;
    if (g_arm_file[0] == '\0') return true;
    return access(g_arm_file, F_OK) == 0;
}

static void log_event(int64_t seq, const char *op, const char *path) {
    if (g_log_path[0] == '\0') return;
    pthread_mutex_lock(&g_log_mu);
    if (g_log_fd < 0 && real_open) {
        g_log_fd = real_open(g_log_path, O_CREAT | O_WRONLY | O_APPEND | O_CLOEXEC, 0600);
    }
    if (g_log_fd >= 0 && real_write) {
        char line[PATH_MAX + 64];
        int len = snprintf(line, sizeof(line), "%lld %s %s\n", (long long)seq, op, path ? path : "");
        if (len > 0) {
            if ((size_t)len >= sizeof(line)) len = (int)sizeof(line) - 1;
            ssize_t ignored = real_write(g_log_fd, line, (size_t)len);
            (void)ignored;
        }
    }
    pthread_mutex_unlock(&g_log_mu);
}

// Returns: 0 = proceed normally, 1 = fail with ENOSPC, 2 = half-write then SIGKILL, 3 = half-write then ENOSPC.
static int fault_check(const char *op, const char *path, bool is_write_op, bool can_enospc) {
    if (t_in_hook || !is_armed() || !is_in_scope(path)) return 0;
    t_in_hook = 1;
    int64_t seq = atomic_fetch_add(&g_counter, 1) + 1;
    log_event(seq, op, path);
    if (g_kill_at > 0 && seq == g_kill_at) {
        if (is_write_op && g_half_write) {
            t_in_hook = 0;
            return 2;
        }
        kill(getpid(), SIGKILL);
    }
    if (can_enospc && g_enospc_at > 0 && seq >= g_enospc_at) {
        t_in_hook = 0;
        if (is_write_op && g_half_write && seq == g_enospc_at) return 3;
        return 1;
    }
    t_in_hook = 0;
    return 0;
}

static bool is_mutating_open_flags(int flags) {
    int acc = flags & O_ACCMODE;
    return acc == O_WRONLY || acc == O_RDWR || (flags & (O_CREAT | O_TRUNC | O_APPEND)) != 0;
}

static bool open_needs_mode(int flags) {
    if ((flags & O_CREAT) != 0) return true;
#ifdef O_TMPFILE
    if ((flags & O_TMPFILE) == O_TMPFILE) return true;
#endif
    return false;
}

int open(const char *pathname, int flags, ...) {
    resolve_reals();
    mode_t mode = 0;
    if (open_needs_mode(flags)) {
        va_list ap;
        va_start(ap, flags);
        mode = (mode_t)va_arg(ap, int);
        va_end(ap);
    }
    if (is_mutating_open_flags(flags)) {
        char full[PATH_MAX];
        if (resolve_dirfd_path(AT_FDCWD, pathname, full, sizeof(full))) {
            if (fault_check("open", full, false, true) == 1) {
                errno = ENOSPC;
                return -1;
            }
        }
    }
    return real_open(pathname, flags, mode);
}

int open64(const char *pathname, int flags, ...) {
    resolve_reals();
    mode_t mode = 0;
    if (open_needs_mode(flags)) {
        va_list ap;
        va_start(ap, flags);
        mode = (mode_t)va_arg(ap, int);
        va_end(ap);
    }
    if (is_mutating_open_flags(flags)) {
        char full[PATH_MAX];
        if (resolve_dirfd_path(AT_FDCWD, pathname, full, sizeof(full))) {
            if (fault_check("open", full, false, true) == 1) {
                errno = ENOSPC;
                return -1;
            }
        }
    }
    return real_open64(pathname, flags, mode);
}

int openat(int dirfd, const char *pathname, int flags, ...) {
    resolve_reals();
    mode_t mode = 0;
    if (open_needs_mode(flags)) {
        va_list ap;
        va_start(ap, flags);
        mode = (mode_t)va_arg(ap, int);
        va_end(ap);
    }
    if (is_mutating_open_flags(flags)) {
        char full[PATH_MAX];
        if (resolve_dirfd_path(dirfd, pathname, full, sizeof(full))) {
            if (fault_check("openat", full, false, true) == 1) {
                errno = ENOSPC;
                return -1;
            }
        }
    }
    return real_openat(dirfd, pathname, flags, mode);
}

ssize_t write(int fd, const void *buf, size_t count) {
    resolve_reals();
    if (g_enabled && !t_in_hook && fd > 2) {
        char path[PATH_MAX];
        if (resolve_fd_path(fd, path, sizeof(path))) {
            int act = fault_check("write", path, true, true);
            if (act == 1) { errno = ENOSPC; return -1; }
            if (act == 2) {
                if (count >= 2) {
                    ssize_t ignored = real_write(fd, buf, count / 2);
                    (void)ignored;
                }
                kill(getpid(), SIGKILL);
            }
            if (act == 3) {
                if (count >= 2) {
                    ssize_t ignored = real_write(fd, buf, count / 2);
                    (void)ignored;
                }
                errno = ENOSPC;
                return -1;
            }
        }
    }
    return real_write(fd, buf, count);
}

ssize_t pwrite(int fd, const void *buf, size_t count, off_t offset) {
    resolve_reals();
    if (g_enabled && !t_in_hook && fd > 2) {
        char path[PATH_MAX];
        if (resolve_fd_path(fd, path, sizeof(path))) {
            int act = fault_check("pwrite", path, true, true);
            if (act == 1) { errno = ENOSPC; return -1; }
            if (act == 2) {
                if (count >= 2) {
                    ssize_t ignored = real_pwrite(fd, buf, count / 2, offset);
                    (void)ignored;
                }
                kill(getpid(), SIGKILL);
            }
            if (act == 3) {
                if (count >= 2) {
                    ssize_t ignored = real_pwrite(fd, buf, count / 2, offset);
                    (void)ignored;
                }
                errno = ENOSPC;
                return -1;
            }
        }
    }
    return real_pwrite(fd, buf, count, offset);
}

ssize_t pwrite64(int fd, const void *buf, size_t count, off64_t offset) {
    resolve_reals();
    if (g_enabled && !t_in_hook && fd > 2) {
        char path[PATH_MAX];
        if (resolve_fd_path(fd, path, sizeof(path))) {
            int act = fault_check("pwrite", path, true, true);
            if (act == 1) { errno = ENOSPC; return -1; }
            if (act == 2) {
                if (count >= 2) {
                    ssize_t ignored = real_pwrite64(fd, buf, count / 2, offset);
                    (void)ignored;
                }
                kill(getpid(), SIGKILL);
            }
            if (act == 3) {
                if (count >= 2) {
                    ssize_t ignored = real_pwrite64(fd, buf, count / 2, offset);
                    (void)ignored;
                }
                errno = ENOSPC;
                return -1;
            }
        }
    }
    return real_pwrite64(fd, buf, count, offset);
}

int fsync(int fd) {
    resolve_reals();
    if (g_enabled && !t_in_hook && fd > 2) {
        char path[PATH_MAX];
        if (resolve_fd_path(fd, path, sizeof(path))) {
            if (fault_check("fsync", path, false, true) == 1) { errno = ENOSPC; return -1; }
        }
    }
    return real_fsync(fd);
}

int fdatasync(int fd) {
    resolve_reals();
    if (g_enabled && !t_in_hook && fd > 2) {
        char path[PATH_MAX];
        if (resolve_fd_path(fd, path, sizeof(path))) {
            if (fault_check("fdatasync", path, false, true) == 1) { errno = ENOSPC; return -1; }
        }
    }
    return real_fdatasync(fd);
}

int rename(const char *oldpath, const char *newpath) {
    resolve_reals();
    char full[PATH_MAX];
    if (resolve_dirfd_path(AT_FDCWD, newpath, full, sizeof(full))) {
        if (fault_check("rename", full, false, true) == 1) { errno = ENOSPC; return -1; }
    }
    return real_rename(oldpath, newpath);
}

int renameat(int olddirfd, const char *oldpath, int newdirfd, const char *newpath) {
    resolve_reals();
    char full[PATH_MAX];
    if (resolve_dirfd_path(newdirfd, newpath, full, sizeof(full))) {
        if (fault_check("renameat", full, false, true) == 1) { errno = ENOSPC; return -1; }
    }
    return real_renameat(olddirfd, oldpath, newdirfd, newpath);
}

int renameat2(int olddirfd, const char *oldpath, int newdirfd, const char *newpath, unsigned int flags) {
    resolve_reals();
    char full[PATH_MAX];
    if (resolve_dirfd_path(newdirfd, newpath, full, sizeof(full))) {
        if (fault_check("renameat2", full, false, true) == 1) { errno = ENOSPC; return -1; }
    }
    return real_renameat2(olddirfd, oldpath, newdirfd, newpath, flags);
}

int link(const char *oldpath, const char *newpath) {
    resolve_reals();
    char full[PATH_MAX];
    if (resolve_dirfd_path(AT_FDCWD, newpath, full, sizeof(full))) {
        if (fault_check("link", full, false, true) == 1) { errno = ENOSPC; return -1; }
    }
    return real_link(oldpath, newpath);
}

int linkat(int olddirfd, const char *oldpath, int newdirfd, const char *newpath, int flags) {
    resolve_reals();
    char full[PATH_MAX];
    if (resolve_dirfd_path(newdirfd, newpath, full, sizeof(full))) {
        if (fault_check("linkat", full, false, true) == 1) { errno = ENOSPC; return -1; }
    }
    return real_linkat(olddirfd, oldpath, newdirfd, newpath, flags);
}

int unlink(const char *pathname) {
    resolve_reals();
    char full[PATH_MAX];
    if (resolve_dirfd_path(AT_FDCWD, pathname, full, sizeof(full))) {
        // Unlinking frees disk space and never fails with ENOSPC on POSIX filesystems; still fires SIGKILL.
        (void)fault_check("unlink", full, false, false);
    }
    return real_unlink(pathname);
}

int unlinkat(int dirfd, const char *pathname, int flags) {
    resolve_reals();
    char full[PATH_MAX];
    if (resolve_dirfd_path(dirfd, pathname, full, sizeof(full))) {
        (void)fault_check("unlinkat", full, false, false);
    }
    return real_unlinkat(dirfd, pathname, flags);
}

int ftruncate(int fd, off_t length) {
    resolve_reals();
    if (g_enabled && !t_in_hook && fd > 2) {
        char path[PATH_MAX];
        if (resolve_fd_path(fd, path, sizeof(path))) {
            if (fault_check("ftruncate", path, false, true) == 1) { errno = ENOSPC; return -1; }
        }
    }
    return real_ftruncate(fd, length);
}

int truncate(const char *path, off_t length) {
    resolve_reals();
    char full[PATH_MAX];
    if (resolve_dirfd_path(AT_FDCWD, path, full, sizeof(full))) {
        if (fault_check("truncate", full, false, true) == 1) { errno = ENOSPC; return -1; }
    }
    return real_truncate(path, length);
}

int mkdir(const char *pathname, mode_t mode) {
    resolve_reals();
    char full[PATH_MAX];
    if (resolve_dirfd_path(AT_FDCWD, pathname, full, sizeof(full))) {
        if (fault_check("mkdir", full, false, true) == 1) { errno = ENOSPC; return -1; }
    }
    return real_mkdir(pathname, mode);
}

int mkdirat(int dirfd, const char *pathname, mode_t mode) {
    resolve_reals();
    char full[PATH_MAX];
    if (resolve_dirfd_path(dirfd, pathname, full, sizeof(full))) {
        if (fault_check("mkdirat", full, false, true) == 1) { errno = ENOSPC; return -1; }
    }
    return real_mkdirat(dirfd, pathname, mode);
}
