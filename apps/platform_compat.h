// Shared header-only C23 cross-platform compatibility layer for Zonda `apps/` C shims.
// Supports Linux, macOS (arm64, `__APPLE__`), and Windows (x64 Clang targeting MSVC ABI, `_WIN32`).
#pragma once

#if defined(_WIN32)
#ifndef _CRT_SECURE_NO_WARNINGS
#define _CRT_SECURE_NO_WARNINGS 1
#endif
#ifndef _CRT_NONSTDC_NO_DEPRECATE
#define _CRT_NONSTDC_NO_DEPRECATE 1
#endif
#endif

#if defined(__APPLE__) && !defined(__STDC_WANT_LIB_EXT1__)
#define __STDC_WANT_LIB_EXT1__ 1
#endif

#if defined(__linux__) && !defined(_GNU_SOURCE)
#define _GNU_SOURCE
#endif

#include <ctype.h>
#include <errno.h>
#include <limits.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#if defined(_WIN32)
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#include <bcrypt.h>
#include <io.h>
#include <process.h>
#include <psapi.h>
#include <sys/stat.h>
#include <wchar.h>

#ifndef SYMBOLIC_LINK_FLAG_ALLOW_UNPRIVILEGED_CREATE
#define SYMBOLIC_LINK_FLAG_ALLOW_UNPRIVILEGED_CREATE 0x2
#endif

#ifndef EOPNOTSUPP
#define EOPNOTSUPP 130
#endif
#ifndef ENOTSUP
#define ENOTSUP 129
#endif
#ifndef ELOOP
#define ELOOP 114
#endif
#ifndef ENOSYS
#define ENOSYS 40
#endif
#ifndef ENOTTY
#define ENOTTY 25
#endif
#ifndef ETIMEDOUT
#define ETIMEDOUT 138
#endif
#else
#include <dirent.h>
#include <fcntl.h>
#include <pthread.h>
#include <strings.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <time.h>
#include <unistd.h>
#if defined(__linux__)
#include <sys/ioctl.h>
#include <sys/random.h>
#elif defined(__APPLE__)
#include <mach/mach.h>
#include <sys/clonefile.h>
#include <sys/resource.h>
#endif
#endif

// ============================================================================
// String helpers
// ============================================================================

static inline char *zonda_strndup(const char *s, size_t n) {
    if (!s) return NULL;
    size_t len = 0;
    while (len < n && s[len] != '\0') len++;
    char *out = (char *)malloc(len + 1);
    if (!out) return NULL;
    if (len > 0) memcpy(out, s, len);
    out[len] = '\0';
    return out;
}

static inline char *zonda_strdup(const char *s) {
    if (!s) return NULL;
    size_t len = strlen(s);
    char *out = (char *)malloc(len + 1);
    if (!out) return NULL;
    memcpy(out, s, len + 1);
    return out;
}

// ============================================================================
// Path classification & manipulation
// ============================================================================

static inline bool zonda_is_sep(char c) {
#if defined(_WIN32)
    return c == '/' || c == '\\';
#else
    return c == '/';
#endif
}

static inline char zonda_path_sep_char(void) {
#if defined(_WIN32)
    return '\\';
#else
    return '/';
#endif
}

static inline bool zonda_is_abs_path(const char *p, size_t len) {
    if (!p || len == 0) return false;
    if (p[0] == '/' || p[0] == '\\') return true;
    if (len >= 2 && isalpha((unsigned char)p[0]) && p[1] == ':') return true;
    return false;
}

// Length of the root prefix of `p` (e.g. 1 for `/foo`, 3 for `C:\foo`, `\\server\share\`).
static inline size_t zonda_path_root_len(const char *p) {
    if (!p || p[0] == '\0') return 0;
#if defined(_WIN32)
    if (isalpha((unsigned char)p[0]) && p[1] == ':') {
        return zonda_is_sep(p[2]) ? 3 : 2;
    }
    if (zonda_is_sep(p[0]) && zonda_is_sep(p[1])) {
        // UNC root: \\server\share\ (or \\server\share)
        size_t i = 2;
        while (p[i] != '\0' && !zonda_is_sep(p[i])) i++;
        if (zonda_is_sep(p[i])) {
            i++;
            while (p[i] != '\0' && !zonda_is_sep(p[i])) i++;
            if (zonda_is_sep(p[i])) i++;
        }
        return i;
    }
    if (zonda_is_sep(p[0])) return 1;
    return 0;
#else
    return (p[0] == '/') ? 1 : 0;
#endif
}

static inline const char *zonda_last_sep(const char *p, size_t len) {
    for (size_t i = len; i > 0; i--) {
        if (zonda_is_sep(p[i - 1])) return p + (i - 1);
    }
    return NULL;
}

static inline bool zonda_path_char_eq(char a, char b) {
#if defined(_WIN32)
    if (zonda_is_sep(a) && zonda_is_sep(b)) return true;
    return tolower((unsigned char)a) == tolower((unsigned char)b);
#else
    return a == b;
#endif
}

// Component-wise prefix check (`path` equals `root` or is a descendant of `root`).
static inline bool zonda_path_is_within(const char *path, const char *root) {
    if (!path || !root) return false;
    size_t rlen = strlen(root);
    if (rlen == 0) return false;
    size_t rroot = zonda_path_root_len(root);
    while (rlen > rroot && zonda_is_sep(root[rlen - 1])) rlen--;
    if (rlen == rroot && rroot > 0) {
        size_t plen = strlen(path);
        if (plen < rlen) return false;
        for (size_t i = 0; i < rlen; i++) {
            if (!zonda_path_char_eq(path[i], root[i])) return false;
        }
        return true;
    }
    size_t plen = strlen(path);
    if (plen < rlen) return false;
    for (size_t i = 0; i < rlen; i++) {
        if (!zonda_path_char_eq(path[i], root[i])) return false;
    }
    return path[rlen] == '\0' || zonda_is_sep(path[rlen]);
}

static inline char *zonda_path_join2(const char *a, const char *b) {
    size_t alen = strlen(a);
    size_t blen = strlen(b);
    bool need_sep = (alen > 0 && !zonda_is_sep(a[alen - 1]));
    char *out = (char *)malloc(alen + (need_sep ? 1 : 0) + blen + 1);
    if (!out) return NULL;
    memcpy(out, a, alen);
    size_t pos = alen;
    if (need_sep) out[pos++] = zonda_path_sep_char();
    memcpy(out + pos, b, blen);
    out[pos + blen] = '\0';
    return out;
}

// Returns parent directory path (caller frees), or NULL if `p` has no parent / is at root.
static inline char *zonda_path_parent(const char *p) {
    if (!p || p[0] == '\0') return NULL;
    size_t len = strlen(p);
    size_t rlen = zonda_path_root_len(p);
    while (len > rlen && zonda_is_sep(p[len - 1])) len--;
    if (len <= rlen) return NULL;
    const char *slash = zonda_last_sep(p, len);
    if (!slash) return NULL;
    size_t idx = (size_t)(slash - p);
    size_t plen = (idx < rlen) ? rlen : (idx == 0 ? 1 : idx);
    char *out = (char *)malloc(plen + 1);
    if (!out) return NULL;
    memcpy(out, p, plen);
    out[plen] = '\0';
    return out;
}

// ============================================================================
// Process ID, monotonic clock, and sleep
// ============================================================================

static inline uint32_t zonda_getpid(void) {
#if defined(_WIN32)
    return (uint32_t)GetCurrentProcessId();
#else
    return (uint32_t)getpid();
#endif
}

static inline uint64_t zonda_mono_ns(void) {
#if defined(_WIN32)
    LARGE_INTEGER freq, ctr;
    if (!QueryPerformanceFrequency(&freq) || freq.QuadPart <= 0) return 0;
    if (!QueryPerformanceCounter(&ctr) || ctr.QuadPart < 0) return 0;
    uint64_t f = (uint64_t)freq.QuadPart;
    uint64_t c = (uint64_t)ctr.QuadPart;
    uint64_t sec = c / f;
    uint64_t rem = c % f;
    return sec * 1000000000ULL + (rem * 1000000000ULL) / f;
#else
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) return 0;
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
#endif
}

static inline void zonda_sleep_ns(uint64_t ns) {
    if (ns == 0) return;
#if defined(_WIN32)
    uint64_t ms = (ns + 999999ULL) / 1000000ULL;
    while (ms > 0xFFFFFFFEULL) {
        Sleep(0xFFFFFFFEU);
        ms -= 0xFFFFFFFEULL;
    }
    Sleep((DWORD)ms);
#else
    struct timespec req = {
        .tv_sec = (time_t)(ns / 1000000000ULL),
        .tv_nsec = (long)(ns % 1000000000ULL),
    };
    while (nanosleep(&req, &req) != 0 && errno == EINTR) {}
#endif
}

// ============================================================================
// Cryptographic randomness & secure memory wipe
// ============================================================================

static inline int zonda_random_bytes(void *buf, size_t len) {
    if (len == 0) return 0;
    if (!buf) {
        errno = EINVAL;
        return -1;
    }
#if defined(_WIN32)
    uint8_t *p = (uint8_t *)buf;
    size_t off = 0;
    while (off < len) {
        size_t rem = len - off;
        ULONG chunk = rem > (size_t)INT_MAX ? (ULONG)INT_MAX : (ULONG)rem;
        NTSTATUS st = BCryptGenRandom(NULL, p + off, chunk, BCRYPT_USE_SYSTEM_PREFERRED_RNG);
        if (st < 0) {
            errno = EIO;
            return -1;
        }
        off += (size_t)chunk;
    }
    return 0;
#elif defined(__APPLE__)
    arc4random_buf(buf, len);
    return 0;
#else
    uint8_t *p = (uint8_t *)buf;
    size_t got = 0;
    while (got < len) {
        ssize_t r = getrandom(p + got, len - got, 0);
        if (r < 0) {
            if (errno == EINTR) continue;
            return -1;
        }
        got += (size_t)r;
    }
    return 0;
#endif
}

static inline void zonda_secure_zero(void *ptr, size_t len) {
    if (!ptr || len == 0) return;
#if defined(_WIN32)
    SecureZeroMemory(ptr, len);
#elif defined(__APPLE__)
    (void)memset_s(ptr, len, 0, len);
#else
    explicit_bzero(ptr, len);
#endif
}

// ============================================================================
// Threads, mutexes, condition variables, and one-time init
// ============================================================================

#if defined(_WIN32)

typedef SRWLOCK zonda_mutex_t;
typedef CONDITION_VARIABLE zonda_cond_t;
typedef INIT_ONCE zonda_once_t;
typedef HANDLE zonda_thread_t;

#define ZONDA_MUTEX_INIT SRWLOCK_INIT
#define ZONDA_COND_INIT CONDITION_VARIABLE_INIT
#define ZONDA_ONCE_INIT INIT_ONCE_STATIC_INIT

static inline void zonda_mutex_init(zonda_mutex_t *mu) { InitializeSRWLock(mu); }
static inline void zonda_mutex_destroy(zonda_mutex_t *mu) { (void)mu; }
static inline void zonda_mutex_lock(zonda_mutex_t *mu) { AcquireSRWLockExclusive(mu); }
static inline void zonda_mutex_unlock(zonda_mutex_t *mu) { ReleaseSRWLockExclusive(mu); }

static inline void zonda_cond_init(zonda_cond_t *cv) { InitializeConditionVariable(cv); }
static inline void zonda_cond_destroy(zonda_cond_t *cv) { (void)cv; }
static inline void zonda_cond_signal(zonda_cond_t *cv) { WakeConditionVariable(cv); }
static inline void zonda_cond_broadcast(zonda_cond_t *cv) { WakeAllConditionVariable(cv); }
static inline void zonda_cond_wait(zonda_cond_t *cv, zonda_mutex_t *mu) {
    (void)SleepConditionVariableSRW(cv, mu, INFINITE, 0);
}

static inline int zonda_cond_timedwait_ms(zonda_cond_t *cv, zonda_mutex_t *mu, uint64_t timeout_ms) {
    DWORD wait_ms = timeout_ms > (uint64_t)(INFINITE - 1U) ? (DWORD)(INFINITE - 1U) : (DWORD)timeout_ms;
    if (SleepConditionVariableSRW(cv, mu, wait_ms, 0)) return 0;
    return (GetLastError() == ERROR_TIMEOUT) ? ETIMEDOUT : EIO;
}

static inline int zonda_cond_timedwait_until_ns(zonda_cond_t *cv, zonda_mutex_t *mu, uint64_t deadline_ns) {
    uint64_t now = zonda_mono_ns();
    if (now >= deadline_ns) return ETIMEDOUT;
    uint64_t rem_ms = (deadline_ns - now + 999999ULL) / 1000000ULL;
    return zonda_cond_timedwait_ms(cv, mu, rem_ms);
}

typedef struct {
    void (*fn)(void);
} zonda_once_ctx_t;

static inline BOOL CALLBACK zonda_once_trampoline(PINIT_ONCE once, PVOID param, PVOID *ctx) {
    (void)once;
    (void)ctx;
    ((zonda_once_ctx_t *)param)->fn();
    return TRUE;
}

static inline void zonda_once(zonda_once_t *once, void (*fn)(void)) {
    zonda_once_ctx_t c = { .fn = fn };
    (void)InitOnceExecuteOnce(once, zonda_once_trampoline, &c, NULL);
}

typedef struct {
    void *(*fn)(void *);
    void *arg;
} zonda_win_thread_arg_t;

static inline unsigned __stdcall zonda_win_thread_trampoline(void *p) {
    zonda_win_thread_arg_t *ta = (zonda_win_thread_arg_t *)p;
    void *(*fn)(void *) = ta->fn;
    void *arg = ta->arg;
    free(ta);
    (void)fn(arg);
    return 0;
}

static inline int zonda_thread_create(zonda_thread_t *t, void *(*fn)(void *), void *arg) {
    zonda_win_thread_arg_t *ta = (zonda_win_thread_arg_t *)malloc(sizeof(*ta));
    if (!ta) return ENOMEM;
    ta->fn = fn;
    ta->arg = arg;
    uintptr_t h = _beginthreadex(NULL, 0, zonda_win_thread_trampoline, ta, 0, NULL);
    if (h == 0) {
        int e = errno != 0 ? errno : EAGAIN;
        free(ta);
        return e;
    }
    *t = (HANDLE)h;
    return 0;
}

static inline void zonda_thread_join(zonda_thread_t t) {
    if (t) {
        (void)WaitForSingleObject(t, INFINITE);
        CloseHandle(t);
    }
}

static inline void zonda_thread_detach(zonda_thread_t t) {
    if (t) CloseHandle(t);
}

#else

typedef pthread_mutex_t zonda_mutex_t;
typedef pthread_cond_t zonda_cond_t;
typedef pthread_once_t zonda_once_t;
typedef pthread_t zonda_thread_t;

#define ZONDA_MUTEX_INIT PTHREAD_MUTEX_INITIALIZER
#define ZONDA_COND_INIT PTHREAD_COND_INITIALIZER
#define ZONDA_ONCE_INIT PTHREAD_ONCE_INIT

static inline void zonda_mutex_init(zonda_mutex_t *mu) { pthread_mutex_init(mu, NULL); }
static inline void zonda_mutex_destroy(zonda_mutex_t *mu) { pthread_mutex_destroy(mu); }
static inline void zonda_mutex_lock(zonda_mutex_t *mu) { pthread_mutex_lock(mu); }
static inline void zonda_mutex_unlock(zonda_mutex_t *mu) { pthread_mutex_unlock(mu); }

static inline void zonda_cond_init(zonda_cond_t *cv) { pthread_cond_init(cv, NULL); }
static inline void zonda_cond_destroy(zonda_cond_t *cv) { pthread_cond_destroy(cv); }
static inline void zonda_cond_signal(zonda_cond_t *cv) { pthread_cond_signal(cv); }
static inline void zonda_cond_broadcast(zonda_cond_t *cv) { pthread_cond_broadcast(cv); }
static inline void zonda_cond_wait(zonda_cond_t *cv, zonda_mutex_t *mu) {
    pthread_cond_wait(cv, mu);
}

static inline int zonda_cond_timedwait_ms(zonda_cond_t *cv, zonda_mutex_t *mu, uint64_t timeout_ms) {
#if defined(__APPLE__)
    struct timespec rel = {
        .tv_sec = (time_t)(timeout_ms / 1000ULL),
        .tv_nsec = (long)((timeout_ms % 1000ULL) * 1000000ULL),
    };
    return pthread_cond_timedwait_relative_np(cv, mu, &rel);
#else
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    ts.tv_sec += (time_t)(timeout_ms / 1000ULL);
    ts.tv_nsec += (long)((timeout_ms % 1000ULL) * 1000000ULL);
    if (ts.tv_nsec >= 1000000000L) {
        ts.tv_sec += 1;
        ts.tv_nsec -= 1000000000L;
    }
    return pthread_cond_clockwait(cv, mu, CLOCK_MONOTONIC, &ts);
#endif
}

static inline int zonda_cond_timedwait_until_ns(zonda_cond_t *cv, zonda_mutex_t *mu, uint64_t deadline_ns) {
#if defined(__APPLE__)
    uint64_t now = zonda_mono_ns();
    if (now >= deadline_ns) return ETIMEDOUT;
    uint64_t rem = deadline_ns - now;
    struct timespec rel = {
        .tv_sec = (time_t)(rem / 1000000000ULL),
        .tv_nsec = (long)(rem % 1000000000ULL),
    };
    return pthread_cond_timedwait_relative_np(cv, mu, &rel);
#else
    struct timespec ts = {
        .tv_sec = (time_t)(deadline_ns / 1000000000ULL),
        .tv_nsec = (long)(deadline_ns % 1000000000ULL),
    };
    return pthread_cond_clockwait(cv, mu, CLOCK_MONOTONIC, &ts);
#endif
}

static inline void zonda_once(zonda_once_t *once, void (*fn)(void)) {
    pthread_once(once, fn);
}

static inline int zonda_thread_create(zonda_thread_t *t, void *(*fn)(void *), void *arg) {
    return pthread_create(t, NULL, fn, arg);
}

static inline void zonda_thread_join(zonda_thread_t t) {
    pthread_join(t, NULL);
}

static inline void zonda_thread_detach(zonda_thread_t t) {
    pthread_detach(t);
}

#endif

// ============================================================================
// UTF-8 filesystem, file identity, atomic staging, and directory listing
// ============================================================================

typedef struct zonda_file_id {
    uint64_t dev;
    uint64_t ino;
    uint64_t nlink;
    int64_t size;
    int64_t mtime_sec;
    int64_t mtime_nsec;
    bool is_reg;
    bool is_dir;
    bool is_symlink;
} zonda_file_id;

#if defined(_WIN32)
typedef HANDLE zonda_fd_t;
#define ZONDA_INVALID_FD INVALID_HANDLE_VALUE
#define ZONDA_REFLINK_CREATES_DST 0

static inline bool zonda_fd_valid(zonda_fd_t fd) {
    return fd != INVALID_HANDLE_VALUE && fd != NULL;
}

static inline int zonda_win32_err_to_errno(DWORD err) {
    switch (err) {
        case ERROR_SUCCESS: return 0;
        case ERROR_FILE_NOT_FOUND:
        case ERROR_PATH_NOT_FOUND: return ENOENT;
        case ERROR_ACCESS_DENIED:
        case ERROR_SHARING_VIOLATION:
        case ERROR_LOCK_VIOLATION: return EACCES;
        case ERROR_ALREADY_EXISTS:
        case ERROR_FILE_EXISTS: return EEXIST;
        case ERROR_DIRECTORY: return ENOTDIR;
        case ERROR_DIR_NOT_EMPTY: return ENOTEMPTY;
        case ERROR_NOT_SAME_DEVICE: return EXDEV;
        case ERROR_DISK_FULL:
        case ERROR_HANDLE_DISK_FULL: return ENOSPC;
        case ERROR_WRITE_PROTECT: return EROFS;
        case ERROR_INVALID_NAME:
        case ERROR_INVALID_PARAMETER:
        case ERROR_BAD_PATHNAME: return EINVAL;
        case ERROR_FILENAME_EXCED_RANGE: return ENAMETOOLONG;
        case ERROR_NOT_ENOUGH_MEMORY:
        case ERROR_OUTOFMEMORY: return ENOMEM;
        case ERROR_CANT_RESOLVE_FILENAME:
        case ERROR_CANT_ACCESS_FILE: return ELOOP;
        case ERROR_NOT_SUPPORTED:
        case ERROR_INVALID_FUNCTION:
        case ERROR_CALL_NOT_IMPLEMENTED: return EOPNOTSUPP;
        default: return EIO;
    }
}

static inline wchar_t *zonda_utf8_to_wide(const char *utf8) {
    if (!utf8) {
        errno = EINVAL;
        return NULL;
    }
    int wlen = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, utf8, -1, NULL, 0);
    if (wlen <= 0) {
        errno = EINVAL;
        return NULL;
    }
    wchar_t *wbuf = (wchar_t *)malloc((size_t)wlen * sizeof(wchar_t));
    if (!wbuf) {
        errno = ENOMEM;
        return NULL;
    }
    if (MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, utf8, -1, wbuf, wlen) <= 0) {
        free(wbuf);
        errno = EINVAL;
        return NULL;
    }
    return wbuf;
}

static inline char *zonda_wide_to_utf8(const wchar_t *wstr) {
    if (!wstr) {
        errno = EINVAL;
        return NULL;
    }
    int len = WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, wstr, -1, NULL, 0, NULL, NULL);
    if (len <= 0) {
        errno = EINVAL;
        return NULL;
    }
    char *buf = (char *)malloc((size_t)len);
    if (!buf) {
        errno = ENOMEM;
        return NULL;
    }
    if (WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, wstr, -1, buf, len, NULL, NULL) <= 0) {
        free(buf);
        errno = EINVAL;
        return NULL;
    }
    return buf;
}

static inline void zonda_fill_file_id_win(HANDLE h, const BY_HANDLE_FILE_INFORMATION *info, zonda_file_id *out) {
    memset(out, 0, sizeof(*out));
    out->dev = (uint64_t)info->dwVolumeSerialNumber;
    out->ino = (((uint64_t)info->nFileIndexHigh) << 32) | (uint64_t)info->nFileIndexLow;
    out->nlink = (uint64_t)info->nNumberOfLinks;
    out->size = (int64_t)((((uint64_t)info->nFileSizeHigh) << 32) | (uint64_t)info->nFileSizeLow);
    uint64_t ft = (((uint64_t)info->ftLastWriteTime.dwHighDateTime) << 32) |
                  (uint64_t)info->ftLastWriteTime.dwLowDateTime;
    const uint64_t epoch_diff = 116444736000000000ULL;
    if (ft >= epoch_diff) {
        uint64_t unix_100ns = ft - epoch_diff;
        out->mtime_sec = (int64_t)(unix_100ns / 10000000ULL);
        out->mtime_nsec = (int64_t)((unix_100ns % 10000000ULL) * 100ULL);
    }
    bool is_reparse = (info->dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0;
    bool is_dir = (info->dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0;
    DWORD ftype = GetFileType(h);
    out->is_symlink = is_reparse;
    out->is_dir = !is_reparse && is_dir;
    out->is_reg = !is_reparse && !is_dir && (ftype == FILE_TYPE_DISK);
}

static inline int zonda_stat_impl_win(const char *path, bool follow, zonda_file_id *out) {
    wchar_t *wpath = zonda_utf8_to_wide(path);
    if (!wpath) return -1;
    DWORD flags = FILE_FLAG_BACKUP_SEMANTICS | (follow ? 0U : FILE_FLAG_OPEN_REPARSE_POINT);
    HANDLE h = CreateFileW(
        wpath,
        0,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        NULL,
        OPEN_EXISTING,
        flags,
        NULL
    );
    free(wpath);
    if (h == INVALID_HANDLE_VALUE) {
        DWORD err = GetLastError();
        if (err == ERROR_PATH_NOT_FOUND) {
            // Distinguish ENOTDIR when an ancestor component is a regular file.
            char *parent = zonda_path_parent(path);
            if (parent) {
                wchar_t *wp = zonda_utf8_to_wide(parent);
                DWORD pa = wp ? GetFileAttributesW(wp) : INVALID_FILE_ATTRIBUTES;
                free(wp);
                free(parent);
                if (pa != INVALID_FILE_ATTRIBUTES && (pa & FILE_ATTRIBUTE_DIRECTORY) == 0) {
                    errno = ENOTDIR;
                    return -1;
                }
            }
        }
        errno = zonda_win32_err_to_errno(err);
        return -1;
    }
    BY_HANDLE_FILE_INFORMATION info;
    if (!GetFileInformationByHandle(h, &info)) {
        DWORD err = GetLastError();
        CloseHandle(h);
        errno = zonda_win32_err_to_errno(err);
        return -1;
    }
    if (out) zonda_fill_file_id_win(h, &info, out);
    CloseHandle(h);
    return 0;
}

static inline int zonda_stat_utf8(const char *path, zonda_file_id *out) {
    return zonda_stat_impl_win(path, true, out);
}

static inline int zonda_lstat_utf8(const char *path, zonda_file_id *out) {
    return zonda_stat_impl_win(path, false, out);
}

static inline int zonda_fstat_fd(zonda_fd_t fd, zonda_file_id *out) {
    BY_HANDLE_FILE_INFORMATION info;
    if (!GetFileInformationByHandle(fd, &info)) {
        errno = zonda_win32_err_to_errno(GetLastError());
        return -1;
    }
    if (out) zonda_fill_file_id_win(fd, &info, out);
    return 0;
}

static inline int zonda_access_readable_utf8(const char *path) {
    wchar_t *wpath = zonda_utf8_to_wide(path);
    if (!wpath) return -1;
    HANDLE h = CreateFileW(
        wpath,
        GENERIC_READ,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        NULL,
        OPEN_EXISTING,
        FILE_FLAG_BACKUP_SEMANTICS,
        NULL
    );
    free(wpath);
    if (h == INVALID_HANDLE_VALUE) {
        errno = zonda_win32_err_to_errno(GetLastError());
        return -1;
    }
    CloseHandle(h);
    return 0;
}

static inline zonda_fd_t zonda_open_ro_nofollow(const char *path, zonda_file_id *out_st) {
    wchar_t *wpath = zonda_utf8_to_wide(path);
    if (!wpath) return ZONDA_INVALID_FD;
    HANDLE h = CreateFileW(
        wpath,
        GENERIC_READ,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        NULL,
        OPEN_EXISTING,
        FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
        NULL
    );
    free(wpath);
    if (h == INVALID_HANDLE_VALUE) {
        errno = zonda_win32_err_to_errno(GetLastError());
        return ZONDA_INVALID_FD;
    }
    zonda_file_id id;
    if (zonda_fstat_fd(h, &id) != 0) {
        int e = errno;
        CloseHandle(h);
        errno = e;
        return ZONDA_INVALID_FD;
    }
    if (id.is_symlink) {
        CloseHandle(h);
        errno = ELOOP;
        return ZONDA_INVALID_FD;
    }
    if (out_st) *out_st = id;
    return h;
}

static inline zonda_fd_t zonda_open_dir_nofollow(const char *path, zonda_file_id *out_st) {
    wchar_t *wpath = zonda_utf8_to_wide(path);
    if (!wpath) return ZONDA_INVALID_FD;
    HANDLE h = CreateFileW(
        wpath,
        FILE_LIST_DIRECTORY | SYNCHRONIZE,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        NULL,
        OPEN_EXISTING,
        FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
        NULL
    );
    free(wpath);
    if (h == INVALID_HANDLE_VALUE) {
        errno = zonda_win32_err_to_errno(GetLastError());
        return ZONDA_INVALID_FD;
    }
    zonda_file_id id;
    if (zonda_fstat_fd(h, &id) != 0) {
        int e = errno;
        CloseHandle(h);
        errno = e;
        return ZONDA_INVALID_FD;
    }
    if (id.is_symlink) {
        CloseHandle(h);
        errno = ELOOP;
        return ZONDA_INVALID_FD;
    }
    if (!id.is_dir) {
        CloseHandle(h);
        errno = ENOTDIR;
        return ZONDA_INVALID_FD;
    }
    if (out_st) *out_st = id;
    return h;
}

static inline zonda_fd_t zonda_create_excl_nofollow(const char *path, bool rw, unsigned mode) {
    (void)mode;
    wchar_t *wpath = zonda_utf8_to_wide(path);
    if (!wpath) return ZONDA_INVALID_FD;
    DWORD access = rw ? (GENERIC_READ | GENERIC_WRITE) : GENERIC_WRITE;
    HANDLE h = CreateFileW(
        wpath,
        access,
        FILE_SHARE_READ,
        NULL,
        CREATE_NEW,
        FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
        NULL
    );
    free(wpath);
    if (h == INVALID_HANDLE_VALUE) {
        errno = zonda_win32_err_to_errno(GetLastError());
        return ZONDA_INVALID_FD;
    }
    return h;
}

static inline int64_t zonda_read_fd(zonda_fd_t fd, void *buf, size_t len) {
    DWORD to_read = len > (size_t)INT_MAX ? (DWORD)INT_MAX : (DWORD)len;
    DWORD got = 0;
    if (!ReadFile(fd, buf, to_read, &got, NULL)) {
        DWORD err = GetLastError();
        if (err == ERROR_BROKEN_PIPE || err == ERROR_HANDLE_EOF) return 0;
        errno = zonda_win32_err_to_errno(err);
        return -1;
    }
    return (int64_t)got;
}

static inline int64_t zonda_write_fd(zonda_fd_t fd, const void *buf, size_t len) {
    DWORD to_write = len > (size_t)INT_MAX ? (DWORD)INT_MAX : (DWORD)len;
    DWORD wrote = 0;
    if (!WriteFile(fd, buf, to_write, &wrote, NULL)) {
        errno = zonda_win32_err_to_errno(GetLastError());
        return -1;
    }
    return (int64_t)wrote;
}

static inline int zonda_lseek_set(zonda_fd_t fd, int64_t offset) {
    LARGE_INTEGER li;
    li.QuadPart = offset;
    if (!SetFilePointerEx(fd, li, NULL, FILE_BEGIN)) {
        errno = zonda_win32_err_to_errno(GetLastError());
        return -1;
    }
    return 0;
}

static inline int zonda_fsync(zonda_fd_t fd) {
    if (!FlushFileBuffers(fd)) {
        errno = zonda_win32_err_to_errno(GetLastError());
        return -1;
    }
    return 0;
}

static inline int zonda_close_fd(zonda_fd_t fd) {
    if (!CloseHandle(fd)) {
        errno = zonda_win32_err_to_errno(GetLastError());
        return -1;
    }
    return 0;
}

static inline int zonda_unlink_utf8(const char *path) {
    wchar_t *wpath = zonda_utf8_to_wide(path);
    if (!wpath) return -1;
    BOOL ok = DeleteFileW(wpath);
    free(wpath);
    if (!ok) {
        errno = zonda_win32_err_to_errno(GetLastError());
        return -1;
    }
    return 0;
}

static inline int zonda_unlinkat_utf8(zonda_fd_t dir_fd, const char *parent_dir, const char *name) {
    if (!parent_dir || !name) {
        errno = EINVAL;
        return -1;
    }
    zonda_file_id dir_id, cur_id;
    if (zonda_fd_valid(dir_fd)) {
        if (zonda_fstat_fd(dir_fd, &dir_id) != 0 || zonda_lstat_utf8(parent_dir, &cur_id) != 0) {
            return -1;
        }
        if (cur_id.is_symlink || dir_id.dev != cur_id.dev || dir_id.ino != cur_id.ino) {
            errno = ELOOP;
            return -1;
        }
    }
    char *full = zonda_path_join2(parent_dir, name);
    if (!full) {
        errno = ENOMEM;
        return -1;
    }
    int rc = zonda_unlink_utf8(full);
    free(full);
    return rc;
}

static inline int zonda_link_utf8(const char *from, const char *to) {
    wchar_t *wfrom = zonda_utf8_to_wide(from);
    wchar_t *wto = zonda_utf8_to_wide(to);
    if (!wfrom || !wto) {
        free(wfrom);
        free(wto);
        return -1;
    }
    BOOL ok = CreateHardLinkW(wto, wfrom, NULL);
    DWORD err = ok ? 0 : GetLastError();
    free(wfrom);
    free(wto);
    if (!ok) {
        errno = zonda_win32_err_to_errno(err);
        return -1;
    }
    return 0;
}

static inline int zonda_rename_utf8(const char *from, const char *to) {
    wchar_t *wfrom = zonda_utf8_to_wide(from);
    wchar_t *wto = zonda_utf8_to_wide(to);
    if (!wfrom || !wto) {
        free(wfrom);
        free(wto);
        return -1;
    }
    BOOL ok = MoveFileExW(wfrom, wto, MOVEFILE_REPLACE_EXISTING);
    DWORD err = ok ? 0 : GetLastError();
    free(wfrom);
    free(wto);
    if (!ok) {
        errno = zonda_win32_err_to_errno(err);
        return -1;
    }
    return 0;
}

static inline int zonda_rename_noreplace(const char *from, const char *to) {
    wchar_t *wfrom = zonda_utf8_to_wide(from);
    wchar_t *wto = zonda_utf8_to_wide(to);
    if (!wfrom || !wto) {
        free(wfrom);
        free(wto);
        return -1;
    }
    // Without MOVEFILE_REPLACE_EXISTING, MoveFileExW fails with ERROR_ALREADY_EXISTS if `to` exists.
    BOOL ok = MoveFileExW(wfrom, wto, 0);
    DWORD err = ok ? 0 : GetLastError();
    free(wfrom);
    free(wto);
    if (!ok) {
        errno = zonda_win32_err_to_errno(err);
        return -1;
    }
    return 0;
}

static inline int zonda_reflink(zonda_fd_t dst_fd, zonda_fd_t src_fd, const char *dst_path) {
    (void)dst_fd;
    (void)src_fd;
    (void)dst_path;
    errno = ENOTSUP;
    return -1;
}

static inline char *zonda_realpath_utf8_win32(const char *path);

static inline char *zonda_realpath_utf8(const char *path) {
    return zonda_realpath_utf8_win32(path);
}

static inline int zonda_mkdir_utf8(const char *path, uint32_t mode) {
    (void)mode;
    wchar_t *wpath = zonda_utf8_to_wide(path);
    if (!wpath) return -1;
    BOOL ok = CreateDirectoryW(wpath, NULL);
    DWORD err = ok ? 0 : GetLastError();
    free(wpath);
    if (!ok) {
        errno = zonda_win32_err_to_errno(err);
        return -1;
    }
    return 0;
}

static inline int zonda_symlink_utf8(const char *target, const char *link_path) {
    wchar_t *wtarget = zonda_utf8_to_wide(target);
    wchar_t *wlink = zonda_utf8_to_wide(link_path);
    if (!wtarget || !wlink) {
        free(wtarget);
        free(wlink);
        return -1;
    }
    DWORD flags = SYMBOLIC_LINK_FLAG_ALLOW_UNPRIVILEGED_CREATE;
    DWORD attrs = GetFileAttributesW(wtarget);
    if (attrs != INVALID_FILE_ATTRIBUTES && (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0) {
        flags |= SYMBOLIC_LINK_FLAG_DIRECTORY;
    }
    BOOLEAN ok = CreateSymbolicLinkW(wlink, wtarget, flags);
    DWORD err = ok ? 0 : GetLastError();
    free(wtarget);
    free(wlink);
    if (!ok) {
        errno = zonda_win32_err_to_errno(err);
        return -1;
    }
    return 0;
}

static inline int zonda_chmod_utf8(const char *path, uint32_t mode) {
    wchar_t *wpath = zonda_utf8_to_wide(path);
    if (!wpath) return -1;
    int rc = _wchmod(wpath, (mode & 0200U) ? (_S_IREAD | _S_IWRITE) : _S_IREAD);
    free(wpath);
    return rc;
}

static inline int zonda_truncate_utf8(const char *path, uint64_t new_len) {
    wchar_t *wpath = zonda_utf8_to_wide(path);
    if (!wpath) return -1;
    HANDLE h = CreateFileW(wpath, GENERIC_WRITE, FILE_SHARE_READ, NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    free(wpath);
    if (h == INVALID_HANDLE_VALUE) {
        errno = zonda_win32_err_to_errno(GetLastError());
        return -1;
    }
    LARGE_INTEGER li;
    li.QuadPart = (LONGLONG)new_len;
    BOOL ok = SetFilePointerEx(h, li, NULL, FILE_BEGIN) && SetEndOfFile(h);
    DWORD err = ok ? 0 : GetLastError();
    CloseHandle(h);
    if (!ok) {
        errno = zonda_win32_err_to_errno(err);
        return -1;
    }
    return 0;
}

static inline FILE *zonda_fopen_utf8(const char *path, const char *mode) {
    wchar_t *wpath = zonda_utf8_to_wide(path);
    wchar_t *wmode = zonda_utf8_to_wide(mode);
    if (!wpath || !wmode) {
        free(wpath);
        free(wmode);
        return NULL;
    }
    FILE *f = _wfopen(wpath, wmode);
    free(wpath);
    free(wmode);
    return f;
}

typedef struct zonda_dir_t {
    HANDLE find_handle;
    WIN32_FIND_DATAW data;
    bool first;
    bool done;
    char *cur_name;
} zonda_dir_t;

static inline zonda_dir_t *zonda_dir_open_utf8(const char *path) {
    if (!path || path[0] == '\0') {
        errno = ENOENT;
        return NULL;
    }
    // Ensure target is an existing directory first.
    zonda_file_id st;
    if (zonda_stat_utf8(path, &st) != 0) return NULL;
    if (!st.is_dir) {
        errno = ENOTDIR;
        return NULL;
    }
    char *pattern = zonda_path_join2(path, "*");
    if (!pattern) {
        errno = ENOMEM;
        return NULL;
    }
    wchar_t *wpat = zonda_utf8_to_wide(pattern);
    free(pattern);
    if (!wpat) return NULL;

    zonda_dir_t *d = (zonda_dir_t *)calloc(1, sizeof(*d));
    if (!d) {
        free(wpat);
        errno = ENOMEM;
        return NULL;
    }
    d->find_handle = FindFirstFileW(wpat, &d->data);
    free(wpat);
    if (d->find_handle == INVALID_HANDLE_VALUE) {
        DWORD err = GetLastError();
        if (err == ERROR_FILE_NOT_FOUND) {
            d->done = true;
            return d;
        }
        free(d);
        errno = zonda_win32_err_to_errno(err);
        return NULL;
    }
    d->first = true;
    return d;
}

static inline const char *zonda_dir_next_utf8(zonda_dir_t *d, int *out_err) {
    if (out_err) *out_err = 0;
    if (!d || d->done) return NULL;
    free(d->cur_name);
    d->cur_name = NULL;
    if (d->first) {
        d->first = false;
    } else {
        if (!FindNextFileW(d->find_handle, &d->data)) {
            DWORD err = GetLastError();
            d->done = true;
            if (err != ERROR_NO_MORE_FILES && out_err) {
                *out_err = zonda_win32_err_to_errno(err);
            }
            return NULL;
        }
    }
    d->cur_name = zonda_wide_to_utf8(d->data.cFileName);
    if (!d->cur_name && out_err) *out_err = errno;
    return d->cur_name;
}

static inline void zonda_dir_close(zonda_dir_t *d) {
    if (!d) return;
    if (d->find_handle && d->find_handle != INVALID_HANDLE_VALUE) {
        FindClose(d->find_handle);
    }
    free(d->cur_name);
    free(d);
}

#else // POSIX (Linux & macOS)

typedef int zonda_fd_t;
#define ZONDA_INVALID_FD (-1)
#if defined(__APPLE__)
#define ZONDA_REFLINK_CREATES_DST 1
#else
#define ZONDA_REFLINK_CREATES_DST 0
#endif

static inline bool zonda_fd_valid(zonda_fd_t fd) {
    return fd >= 0;
}

static inline void zonda_fill_file_id_posix(const struct stat *st, zonda_file_id *out) {
    memset(out, 0, sizeof(*out));
    out->dev = (uint64_t)st->st_dev;
    out->ino = (uint64_t)st->st_ino;
    out->nlink = (uint64_t)st->st_nlink;
    out->size = (int64_t)st->st_size;
#if defined(__APPLE__)
    out->mtime_sec = (int64_t)st->st_mtimespec.tv_sec;
    out->mtime_nsec = (int64_t)st->st_mtimespec.tv_nsec;
#else
    out->mtime_sec = (int64_t)st->st_mtim.tv_sec;
    out->mtime_nsec = (int64_t)st->st_mtim.tv_nsec;
#endif
    out->is_reg = S_ISREG(st->st_mode);
    out->is_dir = S_ISDIR(st->st_mode);
    out->is_symlink = S_ISLNK(st->st_mode);
}

static inline int zonda_stat_utf8(const char *path, zonda_file_id *out) {
    struct stat st;
    if (stat(path, &st) != 0) return -1;
    if (out) zonda_fill_file_id_posix(&st, out);
    return 0;
}

static inline int zonda_lstat_utf8(const char *path, zonda_file_id *out) {
    struct stat st;
    if (lstat(path, &st) != 0) return -1;
    if (out) zonda_fill_file_id_posix(&st, out);
    return 0;
}

static inline int zonda_fstat_fd(zonda_fd_t fd, zonda_file_id *out) {
    struct stat st;
    if (fstat(fd, &st) != 0) return -1;
    if (out) zonda_fill_file_id_posix(&st, out);
    return 0;
}

static inline int zonda_access_readable_utf8(const char *path) {
    return access(path, R_OK);
}

static inline zonda_fd_t zonda_open_ro_nofollow(const char *path, zonda_file_id *out_st) {
    int fd = open(path, O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC);
    if (fd < 0) return -1;
    if (out_st) {
        if (zonda_fstat_fd(fd, out_st) != 0) {
            int e = errno;
            close(fd);
            errno = e;
            return -1;
        }
    }
    return fd;
}

static inline zonda_fd_t zonda_open_dir_nofollow(const char *path, zonda_file_id *out_st) {
    int fd = open(path, O_RDONLY | O_DIRECTORY | O_CLOEXEC | O_NOFOLLOW);
    if (fd < 0) return -1;
    if (out_st) {
        if (zonda_fstat_fd(fd, out_st) != 0) {
            int e = errno;
            close(fd);
            errno = e;
            return -1;
        }
    }
    return fd;
}

static inline zonda_fd_t zonda_create_excl_nofollow(const char *path, bool rw, unsigned mode) {
    int flags = (rw ? O_RDWR : O_WRONLY) | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC;
    return open(path, flags, (mode_t)mode);
}

static inline int64_t zonda_read_fd(zonda_fd_t fd, void *buf, size_t len) {
    return (int64_t)read(fd, buf, len);
}

static inline int64_t zonda_write_fd(zonda_fd_t fd, const void *buf, size_t len) {
    return (int64_t)write(fd, buf, len);
}

static inline int zonda_lseek_set(zonda_fd_t fd, int64_t offset) {
    return (lseek(fd, (off_t)offset, SEEK_SET) == (off_t)offset) ? 0 : -1;
}

static inline int zonda_fsync(zonda_fd_t fd) {
    return fsync(fd);
}

static inline int zonda_close_fd(zonda_fd_t fd) {
    return close(fd);
}

static inline int zonda_unlink_utf8(const char *path) {
    return unlink(path);
}

static inline int zonda_unlinkat_utf8(zonda_fd_t dir_fd, const char *parent_dir, const char *name) {
    (void)parent_dir;
    return unlinkat(dir_fd, name, 0);
}

static inline int zonda_link_utf8(const char *from, const char *to) {
    return link(from, to);
}

static inline int zonda_rename_utf8(const char *from, const char *to) {
    return rename(from, to);
}

static inline int zonda_rename_noreplace(const char *from, const char *to) {
#if defined(__linux__)
    if (renameat2(AT_FDCWD, from, AT_FDCWD, to, RENAME_NOREPLACE) == 0) return 0;
    if (errno != EINVAL && errno != ENOSYS && errno != EOPNOTSUPP) return -1;
#elif defined(__APPLE__)
    if (renamex_np(from, to, RENAME_EXCL) == 0) return 0;
    if (errno != EINVAL && errno != ENOSYS && errno != ENOTSUP && errno != EOPNOTSUPP) return -1;
#endif
    struct stat st;
    if (lstat(to, &st) == 0) {
        errno = EEXIST;
        return -1;
    }
    return rename(from, to);
}

static inline int zonda_reflink(zonda_fd_t dst_fd, zonda_fd_t src_fd, const char *dst_path) {
#if defined(__linux__)
    (void)dst_path;
    // Linux `_IOW(0x94, 9, int)` = FICLONE ioctl for Btrfs/XFS CoW reflink.
    return ioctl(dst_fd, 0x40049409UL, src_fd);
#elif defined(__APPLE__)
    (void)dst_fd;
    if (!dst_path) {
        errno = EINVAL;
        return -1;
    }
    return fclonefileat(src_fd, AT_FDCWD, dst_path, CLONE_NOFOLLOW);
#else
    (void)dst_fd;
    (void)src_fd;
    (void)dst_path;
    errno = ENOTSUP;
    return -1;
#endif
}

static inline char *zonda_realpath_utf8(const char *path) {
    return realpath(path, NULL);
}

static inline int zonda_mkdir_utf8(const char *path, uint32_t mode) {
    return mkdir(path, (mode_t)mode);
}

static inline int zonda_symlink_utf8(const char *target, const char *link_path) {
    return symlink(target, link_path);
}

static inline int zonda_chmod_utf8(const char *path, uint32_t mode) {
    return chmod(path, (mode_t)mode);
}

static inline int zonda_truncate_utf8(const char *path, uint64_t new_len) {
    return truncate(path, (off_t)new_len);
}

static inline FILE *zonda_fopen_utf8(const char *path, const char *mode) {
    return fopen(path, mode);
}

typedef struct zonda_dir_t {
    DIR *dir;
} zonda_dir_t;

static inline zonda_dir_t *zonda_dir_open_utf8(const char *path) {
    DIR *dir = opendir(path);
    if (!dir) return NULL;
    zonda_dir_t *d = (zonda_dir_t *)malloc(sizeof(*d));
    if (!d) {
        closedir(dir);
        errno = ENOMEM;
        return NULL;
    }
    d->dir = dir;
    return d;
}

static inline const char *zonda_dir_next_utf8(zonda_dir_t *d, int *out_err) {
    if (out_err) *out_err = 0;
    if (!d || !d->dir) return NULL;
    errno = 0;
    const struct dirent *entry = readdir(d->dir);
    if (!entry) {
        if (out_err) *out_err = errno;
        return NULL;
    }
    return entry->d_name;
}

static inline void zonda_dir_close(zonda_dir_t *d) {
    if (!d) return;
    if (d->dir) closedir(d->dir);
    free(d);
}

#endif

// ============================================================================
// Process memory (VmRSS / VmHWM in KiB)
// ============================================================================

#if defined(__linux__)
static inline int64_t zonda_read_proc_status_kb(const char *field_prefix) {
    FILE *f = fopen("/proc/self/status", "re");
    if (!f) return -1;
    char line[256];
    size_t plen = strlen(field_prefix);
    int64_t value = -1;
    while (fgets(line, sizeof(line), f)) {
        if (strncmp(line, field_prefix, plen) == 0) {
            unsigned long long kb = 0;
            if (sscanf(line + plen, "%llu", &kb) == 1) {
                value = (int64_t)kb;
            }
            break;
        }
    }
    fclose(f);
    return value;
}
#endif

static inline int64_t zonda_vmrss_kb(void) {
#if defined(__linux__)
    return zonda_read_proc_status_kb("VmRSS:");
#elif defined(__APPLE__)
    mach_task_basic_info_data_t info;
    mach_msg_type_number_t count = MACH_TASK_BASIC_INFO_COUNT;
    if (task_info(mach_task_self(), MACH_TASK_BASIC_INFO, (task_info_t)&info, &count) == KERN_SUCCESS) {
        return (int64_t)(info.resident_size / 1024ULL);
    }
    return -1;
#elif defined(_WIN32)
    PROCESS_MEMORY_COUNTERS pmc;
    if (GetProcessMemoryInfo(GetCurrentProcess(), &pmc, sizeof(pmc))) {
        return (int64_t)(pmc.WorkingSetSize / 1024ULL);
    }
    return -1;
#else
    return -1;
#endif
}

static inline int64_t zonda_vmhwm_kb(void) {
#if defined(__linux__)
    return zonda_read_proc_status_kb("VmHWM:");
#elif defined(__APPLE__)
    mach_task_basic_info_data_t info;
    mach_msg_type_number_t count = MACH_TASK_BASIC_INFO_COUNT;
    if (task_info(mach_task_self(), MACH_TASK_BASIC_INFO, (task_info_t)&info, &count) == KERN_SUCCESS &&
        info.resident_size_max > 0) {
        return (int64_t)(info.resident_size_max / 1024ULL);
    }
    struct rusage ru;
    if (getrusage(RUSAGE_SELF, &ru) == 0) {
        // On macOS, ru_maxrss is in bytes.
        return (int64_t)(ru.ru_maxrss / 1024L);
    }
    return -1;
#elif defined(_WIN32)
    PROCESS_MEMORY_COUNTERS pmc;
    if (GetProcessMemoryInfo(GetCurrentProcess(), &pmc, sizeof(pmc))) {
        return (int64_t)(pmc.PeakWorkingSetSize / 1024ULL);
    }
    return -1;
#else
    return -1;
#endif
}

#if defined(_WIN32) || defined(ZONDA_TEST_WIN32_REALPATH)
static inline char *zonda_realpath_utf8_win32(const char *path) {
    wchar_t *wpath = zonda_utf8_to_wide(path);
    if (!wpath) return NULL;
    HANDLE h = CreateFileW(
        wpath,
        0,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        NULL,
        OPEN_EXISTING,
        FILE_FLAG_BACKUP_SEMANTICS,
        NULL
    );
    free(wpath);
    if (h == INVALID_HANDLE_VALUE) {
        errno = zonda_win32_err_to_errno(GetLastError());
        return NULL;
    }
    DWORD need = GetFinalPathNameByHandleW(h, NULL, 0, FILE_NAME_NORMALIZED | VOLUME_NAME_DOS);
    if (need == 0) {
        DWORD err = GetLastError();
        CloseHandle(h);
        errno = zonda_win32_err_to_errno(err);
        return NULL;
    }
    wchar_t *wout = (wchar_t *)malloc(((size_t)need + 1) * sizeof(wchar_t));
    if (!wout) {
        CloseHandle(h);
        errno = ENOMEM;
        return NULL;
    }
    DWORD got = GetFinalPathNameByHandleW(h, wout, need + 1, FILE_NAME_NORMALIZED | VOLUME_NAME_DOS);
    DWORD err = (got == 0) ? GetLastError() : 0;
    CloseHandle(h);
    if (got == 0) {
        free(wout);
        errno = (err != 0) ? zonda_win32_err_to_errno(err) : EIO;
        return NULL;
    }
    if (got > need) {
        free(wout);
        errno = ERANGE;
        return NULL;
    }
    // Strip leading `\\?\` (converting `\\?\UNC\server\share` to `\\server\share`).
    char *utf8 = NULL;
    if (wcsncmp(wout, L"\\\\?\\UNC\\", 8) == 0) {
        size_t rem = wcslen(wout + 8);
        wchar_t *unc = (wchar_t *)malloc((rem + 3) * sizeof(wchar_t));
        if (!unc) {
            free(wout);
            errno = ENOMEM;
            return NULL;
        }
        unc[0] = L'\\';
        unc[1] = L'\\';
        memcpy(unc + 2, wout + 8, (rem + 1) * sizeof(wchar_t));
        utf8 = zonda_wide_to_utf8(unc);
        free(unc);
    } else if (wcsncmp(wout, L"\\\\?\\", 4) == 0) {
        utf8 = zonda_wide_to_utf8(wout + 4);
    } else {
        utf8 = zonda_wide_to_utf8(wout);
    }
    free(wout);
    return utf8;
}
#endif
