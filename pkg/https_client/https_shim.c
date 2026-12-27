// C23 security-hardened libcurl HTTPS/TLS/SSRF shim for `zonda.https_client`.
//
// Security invariants enforced at the C/socket/TLS boundary:
//  1. Single DNS lookup (`zonda_https_dns_*`): returns ALL resolved IPv4/IPv6 addresses
//     (failing closed on truncation or unknown address families) so Blood validates EVERY IP
//     against `zonda.tools.is_forbidden_endpoint_ip` BEFORE dialing. `getaddrinfo` cannot be
//     interrupted, so it runs on a thread of its own that a timeout or a cancel leaves behind.
//  2. Exact-IP pinning + zero second DNS lookup: `CURLOPT_RESOLVE` pins `host:port:validated_ip`
//     (preserving SNI and certificate SAN verification for `host`), `CURLOPT_RESOLVER_START_FUNCTION`
//     aborts if libcurl ever attempts an unvalidated DNS lookup, and `CURLOPT_OPENSOCKETFUNCTION`
//     verifies the kernel `sockaddr` bytes match the exact validated IP and port before opening
//     the `SOCK_CLOEXEC` socket.
//  3. Strict TLS verification: `CURLOPT_SSL_VERIFYPEER = 1`, `CURLOPT_SSL_VERIFYHOST = 2`,
//     minimum TLS 1.2, system CA roots by default or an isolated custom PEM CA bundle via
//     `CURLOPT_CAINFO_BLOB` (`CAINFO = NULL`, `CAPATH = NULL`) for tests.
//  4. No redirects (`CURLOPT_FOLLOWLOCATION = 0`), no env proxies (`CURLOPT_PROXY = ""`,
//     `CURLOPT_NOPROXY = "*"`), single protocol (`https` or `http`), HTTP/1.1, no connection
//     reuse, no `.netrc`, no signals (`CURLOPT_NOSIGNAL = 1`).
//  5. Strict response body byte cap and header cap enforced incrementally during streaming
//     (aborts immediately on `max_response_bytes + 1` without buffering), monotonic wall-clock
//     timeout, and immediate cancellation via `curl_multi_poll` + `CURLOPT_XFERINFOFUNCTION`.
//  6. Secret hygiene: request headers and URLs are never echoed into error buffers; sensitive
//     request buffers are wiped with `https_secure_zero` before `free`.
#if defined(__APPLE__) && !defined(__STDC_WANT_LIB_EXT1__)
#define __STDC_WANT_LIB_EXT1__ 1
#endif

#if defined(__linux__) && !defined(_GNU_SOURCE)
#define _GNU_SOURCE
#endif

#if defined(_WIN32)
#ifndef _CRT_SECURE_NO_WARNINGS
#define _CRT_SECURE_NO_WARNINGS 1
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>
#include <process.h>
#ifndef ETIMEDOUT
#define ETIMEDOUT 138
#endif
#else
#include <arpa/inet.h>
#include <fcntl.h>
#include <netdb.h>
#include <netinet/in.h>
#include <pthread.h>
#include <signal.h>
#include <strings.h>
#include <sys/socket.h>
#include <sys/types.h>
#include <time.h>
#include <unistd.h>
#endif

#include <curl/curl.h>
#include <errno.h>
#include <limits.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

// Status codes returned to Blood.
enum ZondaHttpsStatus {
    HTTPS_OK = 0,
    HTTPS_ERR_INVALID_ARG = 1,
    HTTPS_ERR_DNS = 2,
    HTTPS_ERR_DNS_EMPTY = 3,
    HTTPS_ERR_SSRF_BLOCKED = 4,
    HTTPS_ERR_TLS = 5,
    HTTPS_ERR_TIMEOUT = 6,
    HTTPS_ERR_PAYLOAD_TOO_LARGE = 7,
    HTTPS_ERR_CANCELLED = 8,
    HTTPS_ERR_CONNECT = 9,
    HTTPS_ERR_TRANSPORT = 10,
    HTTPS_ERR_OOM = 11,
    HTTPS_ERR_HEADERS_TOO_LARGE = 12,
};

enum ZondaHttpsMethod {
    HTTPS_METHOD_GET = 0,
    HTTPS_METHOD_POST = 1,
    HTTPS_METHOD_PUT = 2,
};

static const size_t MAX_CAPTURED_HEADERS = 128;
static const size_t MAX_CAPTURED_HEADER_BYTES = 64 * 1024;
static const size_t MAX_DNS_RESULTS = 256;

static void https_secure_zero(void *ptr, size_t len) {
    if (!ptr || len == 0) return;
#if defined(_WIN32)
    SecureZeroMemory(ptr, len);
#elif defined(__APPLE__)
    (void)memset_s(ptr, len, 0, len);
#else
    explicit_bzero(ptr, len);
#endif
}

static uint64_t monotonic_now_ns(void) {
#if defined(_WIN32)
    LARGE_INTEGER freq, ctr;
    if (!QueryPerformanceFrequency(&freq) || freq.QuadPart <= 0) return 0;
    if (!QueryPerformanceCounter(&ctr) || ctr.QuadPart < 0) return 0;
    uint64_t f = (uint64_t)freq.QuadPart;
    uint64_t c = (uint64_t)ctr.QuadPart;
    return (c / f) * 1000000000ULL + ((c % f) * 1000000000ULL) / f;
#else
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) {
        return 0;
    }
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
#endif
}

#if defined(_WIN32)

typedef SRWLOCK https_mutex_t;
typedef CONDITION_VARIABLE https_cond_t;
#define HTTPS_MUTEX_INIT SRWLOCK_INIT

static inline void https_mutex_init(https_mutex_t *mu) { InitializeSRWLock(mu); }
static inline void https_mutex_destroy(https_mutex_t *mu) { (void)mu; }
static inline void https_mutex_lock(https_mutex_t *mu) { AcquireSRWLockExclusive(mu); }
static inline void https_mutex_unlock(https_mutex_t *mu) { ReleaseSRWLockExclusive(mu); }

static inline void https_cond_init(https_cond_t *cv) { InitializeConditionVariable(cv); }
static inline void https_cond_destroy(https_cond_t *cv) { (void)cv; }
static inline void https_cond_signal(https_cond_t *cv) { WakeConditionVariable(cv); }

static inline int https_cond_timedwait_until_ns(https_cond_t *cv, https_mutex_t *mu, uint64_t deadline_ns) {
    uint64_t now = monotonic_now_ns();
    if (now >= deadline_ns) return ETIMEDOUT;
    uint64_t rem_ms = (deadline_ns - now + 999999ULL) / 1000000ULL;
    DWORD wait_ms = rem_ms > (uint64_t)(INFINITE - 1U) ? (DWORD)(INFINITE - 1U) : (DWORD)rem_ms;
    if (SleepConditionVariableSRW(cv, mu, wait_ms, 0)) return 0;
    return (GetLastError() == ERROR_TIMEOUT) ? ETIMEDOUT : EIO;
}

static INIT_ONCE g_curl_init_once = INIT_ONCE_STATIC_INIT;
static CURLcode g_curl_init_rc = CURLE_OK;

static BOOL CALLBACK init_curl_once_win(PINIT_ONCE once, PVOID param, PVOID *ctx) {
    (void)once;
    (void)param;
    (void)ctx;
    WSADATA wsa;
    if (WSAStartup(MAKEWORD(2, 2), &wsa) != 0) {
        g_curl_init_rc = CURLE_FAILED_INIT;
        return TRUE;
    }
    g_curl_init_rc = curl_global_init(CURL_GLOBAL_DEFAULT);
    return TRUE;
}

static bool ensure_curl_init(void) {
    (void)InitOnceExecuteOnce(&g_curl_init_once, init_curl_once_win, NULL, NULL);
    return g_curl_init_rc == CURLE_OK;
}

#else

typedef pthread_mutex_t https_mutex_t;
typedef pthread_cond_t https_cond_t;
#define HTTPS_MUTEX_INIT PTHREAD_MUTEX_INITIALIZER

static inline void https_mutex_init(https_mutex_t *mu) { pthread_mutex_init(mu, NULL); }
static inline void https_mutex_destroy(https_mutex_t *mu) { pthread_mutex_destroy(mu); }
static inline void https_mutex_lock(https_mutex_t *mu) { pthread_mutex_lock(mu); }
static inline void https_mutex_unlock(https_mutex_t *mu) { pthread_mutex_unlock(mu); }

static inline void https_cond_init(https_cond_t *cv) { pthread_cond_init(cv, NULL); }
static inline void https_cond_destroy(https_cond_t *cv) { pthread_cond_destroy(cv); }
static inline void https_cond_signal(https_cond_t *cv) { pthread_cond_signal(cv); }

static inline int https_cond_timedwait_until_ns(https_cond_t *cv, https_mutex_t *mu, uint64_t deadline_ns) {
#if defined(__APPLE__)
    uint64_t now = monotonic_now_ns();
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

static pthread_once_t g_curl_init_once = PTHREAD_ONCE_INIT;
static CURLcode g_curl_init_rc = CURLE_OK;

static void init_curl_once(void) {
    g_curl_init_rc = curl_global_init(CURL_GLOBAL_DEFAULT);
}

static bool ensure_curl_init(void) {
    pthread_once(&g_curl_init_once, init_curl_once);
    return g_curl_init_rc == CURLE_OK;
}

#endif

static uint64_t deadline_after_ms(uint64_t ms) {
    uint64_t now = monotonic_now_ns();
    if (ms > (UINT64_MAX - now) / 1000000ULL) return UINT64_MAX;
    return now + ms * 1000000ULL;
}

static void set_err(uint8_t *buf, size_t cap, const char *msg) {
    if (!buf || cap == 0) return;
    if (!msg) {
        buf[0] = '\0';
        return;
    }
    snprintf((char *)buf, cap, "%s", msg);
}

static bool has_ctl_or_nul(const uint8_t *p, size_t len) {
    for (size_t i = 0; i < len; i++) {
        if (p[i] == '\0' || p[i] == '\r' || p[i] == '\n') return true;
    }
    return false;
}

static char *dup_cstr_checked(const uint8_t *p, size_t len) {
    if (len > 0 && !p) return NULL;
    if (has_ctl_or_nul(p, len)) return NULL;
    char *s = malloc(len + 1);
    if (!s) return NULL;
    if (len > 0) memcpy(s, p, len);
    s[len] = '\0';
    return s;
}

static bool is_ip_literal(const char *host) {
    struct in_addr v4;
    struct in6_addr v6;
    return inet_pton(AF_INET, host, &v4) == 1 || inet_pton(AF_INET6, host, &v6) == 1;
}

// ---------------------------------------------------------------------------
// Thread-safe generational ref-counted cancellation handle table
// (Zero raw pointer exposure: immune to use-after-free, double-free, and forgery)
// ---------------------------------------------------------------------------

#define MAX_CANCEL_SLOTS 1024U

typedef struct {
    uint64_t generation; // Always >= 1 when active
    uint32_t refs;
    atomic_int cancelled;
    bool active;
} CancelSlot;

static https_mutex_t g_cancel_mu = HTTPS_MUTEX_INIT;
static CancelSlot g_cancel_slots[MAX_CANCEL_SLOTS];
static uint64_t g_cancel_next_gen = 1;

static uint64_t make_cancel_handle(uint32_t idx, uint64_t gen) {
    return (gen << 16) | (uint64_t)(idx & 0xFFFFU);
}

static bool decode_cancel_handle(uint64_t handle, uint32_t *out_idx, uint64_t *out_gen) {
    if (handle == 0) return false;
    uint32_t idx = (uint32_t)(handle & 0xFFFFU);
    uint64_t gen = handle >> 16;
    if (idx >= MAX_CANCEL_SLOTS || gen == 0) return false;
    *out_idx = idx;
    *out_gen = gen;
    return true;
}

uint64_t zonda_https_cancel_new(void) {
    https_mutex_lock(&g_cancel_mu);
    uint64_t handle = 0;
    for (uint32_t i = 0; i < MAX_CANCEL_SLOTS; i++) {
        if (!g_cancel_slots[i].active) {
            uint64_t gen = g_cancel_next_gen++;
            if (gen == 0 || gen > ((UINT64_MAX >> 16) - 1)) {
                g_cancel_next_gen = 1;
                gen = g_cancel_next_gen++;
            }
            g_cancel_slots[i].generation = gen;
            g_cancel_slots[i].refs = 1;
            atomic_store_explicit(&g_cancel_slots[i].cancelled, 0, memory_order_release);
            g_cancel_slots[i].active = true;
            handle = make_cancel_handle(i, gen);
            break;
        }
    }
    https_mutex_unlock(&g_cancel_mu);
    return handle;
}

uint64_t zonda_https_cancel_retain(uint64_t handle) {
    uint32_t idx = 0;
    uint64_t gen = 0;
    if (!decode_cancel_handle(handle, &idx, &gen)) return 0;
    https_mutex_lock(&g_cancel_mu);
    uint64_t out = 0;
    if (g_cancel_slots[idx].active && g_cancel_slots[idx].generation == gen && g_cancel_slots[idx].refs < UINT32_MAX) {
        g_cancel_slots[idx].refs++;
        out = handle;
    }
    https_mutex_unlock(&g_cancel_mu);
    return out;
}

void zonda_https_cancel_signal(uint64_t handle) {
    uint32_t idx = 0;
    uint64_t gen = 0;
    if (!decode_cancel_handle(handle, &idx, &gen)) return;
    https_mutex_lock(&g_cancel_mu);
    if (g_cancel_slots[idx].active && g_cancel_slots[idx].generation == gen) {
        atomic_store_explicit(&g_cancel_slots[idx].cancelled, 1, memory_order_release);
    }
    https_mutex_unlock(&g_cancel_mu);
}

int32_t zonda_https_cancel_is_set(uint64_t handle) {
    uint32_t idx = 0;
    uint64_t gen = 0;
    if (!decode_cancel_handle(handle, &idx, &gen)) return 0;
    https_mutex_lock(&g_cancel_mu);
    int32_t set = 1; // Fail-closed: a stale/closed handle is treated as cancelled.
    if (g_cancel_slots[idx].active && g_cancel_slots[idx].generation == gen) {
        set = atomic_load_explicit(&g_cancel_slots[idx].cancelled, memory_order_acquire) != 0 ? 1 : 0;
    }
    https_mutex_unlock(&g_cancel_mu);
    return set;
}

void zonda_https_cancel_release(uint64_t handle) {
    uint32_t idx = 0;
    uint64_t gen = 0;
    if (!decode_cancel_handle(handle, &idx, &gen)) return;
    https_mutex_lock(&g_cancel_mu);
    if (g_cancel_slots[idx].active && g_cancel_slots[idx].generation == gen) {
        if (g_cancel_slots[idx].refs > 1) {
            g_cancel_slots[idx].refs--;
        } else {
            g_cancel_slots[idx].refs = 0;
            g_cancel_slots[idx].active = false;
            g_cancel_slots[idx].generation = 0;
            atomic_store_explicit(&g_cancel_slots[idx].cancelled, 0, memory_order_release);
        }
    }
    https_mutex_unlock(&g_cancel_mu);
}

// ---------------------------------------------------------------------------
// Single-shot DNS resolution returning ALL resolved IPs for SSRF validation
// ---------------------------------------------------------------------------

static int32_t resolve_host_blocking(
    const char *host,
    uint16_t port,
    uint8_t *out_ips_ptr,
    size_t out_ips_cap,
    uint64_t *out_ips_len,
    uint8_t *err_ptr,
    size_t err_cap
) {
    char port_str[16];
    snprintf(port_str, sizeof(port_str), "%u", (unsigned)port);

    struct addrinfo hints;
    memset(&hints, 0, sizeof(hints));
    hints.ai_family = AF_UNSPEC;
    hints.ai_socktype = SOCK_STREAM;
    hints.ai_protocol = IPPROTO_TCP;

    struct addrinfo *res = NULL;
    int gai_rc = getaddrinfo(host, port_str, &hints, &res);
    if (gai_rc != 0) {
        char msg[256];
#if defined(_WIN32)
        snprintf(msg, sizeof(msg), "DNS resolution failed: %s", gai_strerrorA(gai_rc));
#else
        snprintf(msg, sizeof(msg), "DNS resolution failed: %s", gai_strerror(gai_rc));
#endif
        set_err(err_ptr, err_cap, msg);
        return HTTPS_ERR_DNS;
    }
    if (!res) {
        set_err(err_ptr, err_cap, "DNS resolution returned zero addresses");
        return HTTPS_ERR_DNS_EMPTY;
    }

    char seen[MAX_DNS_RESULTS][INET6_ADDRSTRLEN];
    size_t seen_count = 0;
    size_t written = 0;
    int32_t rc = HTTPS_OK;

    for (struct addrinfo *ai = res; ai != NULL; ai = ai->ai_next) {
        char ip_str[INET6_ADDRSTRLEN];
        if (ai->ai_family == AF_INET) {
            const struct sockaddr_in *sin = (const struct sockaddr_in *)ai->ai_addr;
            if (!inet_ntop(AF_INET, &sin->sin_addr, ip_str, sizeof(ip_str))) {
                set_err(err_ptr, err_cap, "failed to format resolved IPv4 address");
                rc = HTTPS_ERR_DNS;
                break;
            }
        } else if (ai->ai_family == AF_INET6) {
            const struct sockaddr_in6 *sin6 = (const struct sockaddr_in6 *)ai->ai_addr;
            if (!inet_ntop(AF_INET6, &sin6->sin6_addr, ip_str, sizeof(ip_str))) {
                set_err(err_ptr, err_cap, "failed to format resolved IPv6 address");
                rc = HTTPS_ERR_DNS;
                break;
            }
        } else {
            // Fail closed on unknown address families rather than skipping.
            set_err(err_ptr, err_cap, "DNS resolution returned unsupported address family");
            rc = HTTPS_ERR_SSRF_BLOCKED;
            break;
        }

        bool dup = false;
        for (size_t i = 0; i < seen_count; i++) {
            if (strcmp(seen[i], ip_str) == 0) {
                dup = true;
                break;
            }
        }
        if (dup) continue;

        if (seen_count >= MAX_DNS_RESULTS) {
            // Fail closed: never allow unvalidated trailing DNS records past cap.
            set_err(err_ptr, err_cap, "DNS resolution exceeded maximum address count");
            rc = HTTPS_ERR_DNS;
            break;
        }
        snprintf(seen[seen_count], sizeof(seen[seen_count]), "%s", ip_str);
        seen_count++;

        size_t ip_len = strlen(ip_str);
        if (ip_len + 1 > out_ips_cap - written) {
            set_err(err_ptr, err_cap, "DNS resolution output exceeded buffer capacity");
            rc = HTTPS_ERR_DNS;
            break;
        }
        memcpy(out_ips_ptr + written, ip_str, ip_len);
        written += ip_len;
        out_ips_ptr[written++] = '\n';
    }

    freeaddrinfo(res);
    if (rc != HTTPS_OK) {
        return rc;
    }
    if (seen_count == 0) {
        set_err(err_ptr, err_cap, "DNS resolution returned zero addresses");
        return HTTPS_ERR_DNS_EMPTY;
    }
    *out_ips_len = (uint64_t)written;
    return HTTPS_OK;
}

#define DNS_IPS_CAP (16U * 1024U)
#define DNS_ERR_CAP 256U

// One lookup, shared by its caller and its thread. The last of the two to let go frees it.
typedef struct {
    https_mutex_t mu;
    https_cond_t cv;
    uint32_t refs;
    bool done;
    uint16_t port;
    uint64_t deadline_ns;
    int32_t rc;
    uint64_t ips_len;
    uint8_t ips[DNS_IPS_CAP];
    uint8_t err[DNS_ERR_CAP];
    char host[256];
} DnsLookup;

static void dns_unref(DnsLookup *d) {
    https_mutex_lock(&d->mu);
    bool last = --d->refs == 0;
    https_mutex_unlock(&d->mu);
    if (!last) return;
    https_cond_destroy(&d->cv);
    https_mutex_destroy(&d->mu);
    free(d);
}

static void dns_thread_run(DnsLookup *d) {
    // Nobody reads the results before `done`, so they need no lock until then.
    d->rc = resolve_host_blocking(d->host, d->port, d->ips, sizeof(d->ips), &d->ips_len, d->err, sizeof(d->err));
    https_mutex_lock(&d->mu);
    d->done = true;
    https_cond_signal(&d->cv);
    https_mutex_unlock(&d->mu);
    dns_unref(d);
}

#if defined(_WIN32)
static unsigned __stdcall dns_thread_win(void *arg) {
    dns_thread_run((DnsLookup *)arg);
    return 0;
}
#else
static void *dns_thread(void *arg) {
    dns_thread_run((DnsLookup *)arg);
    return NULL;
}
#endif

int32_t zonda_https_dns_start(
    const uint8_t *host_ptr,
    size_t host_len,
    uint16_t port,
    uint64_t timeout_ms,
    uint64_t *out_handle,
    uint8_t *err_ptr,
    size_t err_cap
) {
    if (out_handle) *out_handle = 0;
    if (!ensure_curl_init()) {
        set_err(err_ptr, err_cap, "failed to initialize networking runtime");
        return HTTPS_ERR_TRANSPORT;
    }
    if (!out_handle || !host_ptr || host_len == 0 || host_len > 255 || port == 0 || timeout_ms == 0) {
        set_err(err_ptr, err_cap, "invalid arguments to DNS resolver");
        return HTTPS_ERR_INVALID_ARG;
    }
    if (has_ctl_or_nul(host_ptr, host_len)) {
        set_err(err_ptr, err_cap, "host contains forbidden control or NUL bytes");
        return HTTPS_ERR_INVALID_ARG;
    }
    DnsLookup *d = calloc(1, sizeof(DnsLookup));
    if (!d) {
        set_err(err_ptr, err_cap, "out of memory allocating DNS lookup");
        return HTTPS_ERR_OOM;
    }
    memcpy(d->host, host_ptr, host_len);
    d->port = port;
    d->refs = 2;
    d->deadline_ns = deadline_after_ms(timeout_ms);
    https_mutex_init(&d->mu);
    https_cond_init(&d->cv);

#if defined(_WIN32)
    uintptr_t th = _beginthreadex(NULL, 0, dns_thread_win, d, 0, NULL);
    if (th == 0) {
        d->refs = 1;
        dns_unref(d);
        set_err(err_ptr, err_cap, "cannot start a DNS lookup thread");
        return HTTPS_ERR_OOM;
    }
    CloseHandle((HANDLE)th);
#else
    // The thread takes no signals: those belong to the program's own threads.
    sigset_t all, before;
    sigfillset(&all);
    pthread_sigmask(SIG_SETMASK, &all, &before);
    pthread_t thread;
    int trc = pthread_create(&thread, NULL, dns_thread, d);
    pthread_sigmask(SIG_SETMASK, &before, NULL);
    if (trc != 0) {
        d->refs = 1;
        dns_unref(d);
        set_err(err_ptr, err_cap, "cannot start a DNS lookup thread");
        return HTTPS_ERR_OOM;
    }
    pthread_detach(thread);
#endif
    *out_handle = (uint64_t)(uintptr_t)d;
    return HTTPS_OK;
}

// Waits up to `wait_ms` for the lookup. Once `*out_done` is 1 the answer says how it ended, and
// `*out_left_ms` (at least 1) what is left of its `timeout_ms` for the request itself.
int32_t zonda_https_dns_poll(
    uint64_t handle,
    uint32_t wait_ms,
    uint32_t *out_done,
    uint64_t *out_left_ms,
    uint8_t *out_ips_ptr,
    size_t out_ips_cap,
    uint64_t *out_ips_len,
    uint8_t *err_ptr,
    size_t err_cap
) {
    if (out_done) *out_done = 0;
    if (out_left_ms) *out_left_ms = 0;
    if (out_ips_len) *out_ips_len = 0;
    if (handle == 0 || !out_done || !out_left_ms || !out_ips_ptr || !out_ips_len) {
        set_err(err_ptr, err_cap, "invalid DNS lookup handle");
        return HTTPS_ERR_INVALID_ARG;
    }
    DnsLookup *d = (DnsLookup *)(uintptr_t)handle;
    uint64_t until = deadline_after_ms(wait_ms);
    if (until > d->deadline_ns) until = d->deadline_ns;
    https_mutex_lock(&d->mu);
    while (!d->done) {
        if (https_cond_timedwait_until_ns(&d->cv, &d->mu, until) != 0) break;
    }
    bool done = d->done;
    https_mutex_unlock(&d->mu);

    uint64_t now = monotonic_now_ns();
    if (now >= d->deadline_ns) {
        *out_done = 1;
        set_err(err_ptr, err_cap, "HTTP request timed out");
        return HTTPS_ERR_TIMEOUT;
    }
    if (!done) return HTTPS_OK;
    *out_done = 1;
    *out_left_ms = (d->deadline_ns - now + 999999ULL) / 1000000ULL;
    if (d->rc != HTTPS_OK) {
        set_err(err_ptr, err_cap, (const char *)d->err);
        return d->rc;
    }
    if (d->ips_len > out_ips_cap) {
        set_err(err_ptr, err_cap, "DNS resolution output exceeded buffer capacity");
        return HTTPS_ERR_DNS;
    }
    memcpy(out_ips_ptr, d->ips, (size_t)d->ips_len);
    *out_ips_len = d->ips_len;
    return HTTPS_OK;
}

// Lets go of a lookup, finished or not.
void zonda_https_dns_destroy(uint64_t handle) {
    if (handle != 0) dns_unref((DnsLookup *)(uintptr_t)handle);
}

// ---------------------------------------------------------------------------
// Stepped curl_multi HTTPS/HTTP request with pinned socket, strict TLS, bounds
// ---------------------------------------------------------------------------

typedef struct {
    char *name;
    size_t name_len;
    char *value;
    size_t value_len;
} CapturedHeader;

typedef struct {
    CURLM *multi;
    CURL *easy;
    struct curl_slist *resolve_list;
    struct curl_slist *header_list;

    // Pinned validated destination checked at `socket()` time.
    int pinned_af;
    uint8_t pinned_addr[16];
    uint16_t pinned_port_net;

    // Request body ownership (zeroed before free).
    uint8_t *req_body;
    size_t req_body_len;
    size_t req_body_pos;

    // Bounded response body buffer.
    uint8_t *resp_body;
    size_t resp_body_len;
    size_t resp_body_cap;
    size_t max_response_bytes;

    // Bounded response headers.
    CapturedHeader *headers;
    size_t header_count;
    size_t header_cap;
    size_t header_bytes_total;

    // Wall-clock deadline and cancellation.
    uint64_t deadline_ns;
    uint64_t cancel_handle;
    atomic_int *cancel_atomic;

    // Outcome flags set by callbacks.
    bool is_https;
    bool done;
    bool body_overflow;
    bool header_overflow;
    bool timed_out;
    bool cancelled;
    bool ssrf_socket_mismatch;
    bool dns_attempted;
    bool oom;

    long http_status;
    char curl_err[CURL_ERROR_SIZE];
} HttpsReqCtx;

static void clear_captured_headers(HttpsReqCtx *ctx) {
    for (size_t i = 0; i < ctx->header_count; i++) {
        free(ctx->headers[i].name);
        free(ctx->headers[i].value);
    }
    ctx->header_count = 0;
    // Note: `header_bytes_total` is intentionally monotonic across 1xx interim blocks
    // to prevent infinite interim-header flood DoS.
}

static bool ctx_check_abort(HttpsReqCtx *ctx) {
    if (ctx->cancelled) return true;
    if (ctx->cancel_atomic && atomic_load_explicit(ctx->cancel_atomic, memory_order_acquire) != 0) {
        ctx->cancelled = true;
        return true;
    }
    if (ctx->deadline_ns > 0) {
        uint64_t now = monotonic_now_ns();
        if (now >= ctx->deadline_ns) {
            ctx->timed_out = true;
            return true;
        }
    }
    return false;
}

static int zonda_block_dns_resolver(void *resolver_state, void *reserved, void *userdata) {
    (void)resolver_state;
    (void)reserved;
    HttpsReqCtx *ctx = (HttpsReqCtx *)userdata;
    if (ctx) {
        ctx->dns_attempted = true;
    }
    return 1; // Unconditionally abort if libcurl ever attempts DNS resolution.
}

static curl_socket_t zonda_pinned_opensocket(
    void *clientp,
    curlsocktype purpose,
    struct curl_sockaddr *address
) {
    HttpsReqCtx *ctx = (HttpsReqCtx *)clientp;
    if (!ctx || !address || purpose != CURLSOCKTYPE_IPCXN) {
        if (ctx) ctx->ssrf_socket_mismatch = true;
        return CURL_SOCKET_BAD;
    }
    if (address->family != ctx->pinned_af) {
        ctx->ssrf_socket_mismatch = true;
        return CURL_SOCKET_BAD;
    }
    if (address->family == AF_INET) {
        if (address->addrlen < sizeof(struct sockaddr_in)) {
            ctx->ssrf_socket_mismatch = true;
            return CURL_SOCKET_BAD;
        }
        const struct sockaddr_in *sin = (const struct sockaddr_in *)&address->addr;
        if (sin->sin_port != ctx->pinned_port_net ||
            memcmp(&sin->sin_addr, ctx->pinned_addr, 4) != 0) {
            ctx->ssrf_socket_mismatch = true;
            return CURL_SOCKET_BAD;
        }
    } else if (address->family == AF_INET6) {
        if (address->addrlen < sizeof(struct sockaddr_in6)) {
            ctx->ssrf_socket_mismatch = true;
            return CURL_SOCKET_BAD;
        }
        const struct sockaddr_in6 *sin6 = (const struct sockaddr_in6 *)&address->addr;
        if (sin6->sin6_port != ctx->pinned_port_net ||
            memcmp(&sin6->sin6_addr, ctx->pinned_addr, 16) != 0) {
            ctx->ssrf_socket_mismatch = true;
            return CURL_SOCKET_BAD;
        }
    } else {
        ctx->ssrf_socket_mismatch = true;
        return CURL_SOCKET_BAD;
    }

#if defined(_WIN32)
    SOCKET s = WSASocketW(
        address->family,
        address->socktype,
        address->protocol,
        NULL,
        0,
        WSA_FLAG_OVERLAPPED | WSA_FLAG_NO_HANDLE_INHERIT
    );
    if (s == INVALID_SOCKET) {
        return CURL_SOCKET_BAD;
    }
    return (curl_socket_t)s;
#elif defined(__linux__)
    int fd = socket(address->family, address->socktype | SOCK_CLOEXEC, address->protocol);
    if (fd < 0) {
        return CURL_SOCKET_BAD;
    }
    return fd;
#else
    int fd = socket(address->family, address->socktype, address->protocol);
    if (fd < 0) {
        return CURL_SOCKET_BAD;
    }
    int flags = fcntl(fd, F_GETFD);
    if (flags < 0 || fcntl(fd, F_SETFD, flags | FD_CLOEXEC) < 0) {
        close(fd);
        return CURL_SOCKET_BAD;
    }
    return fd;
#endif
}

static int zonda_xferinfo_cb(
    void *clientp,
    curl_off_t dltotal,
    curl_off_t dlnow,
    curl_off_t ultotal,
    curl_off_t ulnow
) {
    (void)dltotal;
    (void)dlnow;
    (void)ultotal;
    (void)ulnow;
    HttpsReqCtx *ctx = (HttpsReqCtx *)clientp;
    if (!ctx) return 1;
    if (ctx_check_abort(ctx)) {
        return 1;
    }
    return 0;
}

static size_t zonda_read_cb(char *ptr, size_t size, size_t nmemb, void *userdata) {
    HttpsReqCtx *ctx = (HttpsReqCtx *)userdata;
    if (!ctx) return CURL_READFUNC_ABORT;
    if (ctx_check_abort(ctx)) return CURL_READFUNC_ABORT;
    if (size == 0 || nmemb == 0) return 0;
    if (nmemb > SIZE_MAX / size) return CURL_READFUNC_ABORT;
    size_t max_copy = size * nmemb;
    size_t rem = ctx->req_body_len - ctx->req_body_pos;
    if (rem == 0) return 0;
    size_t to_copy = rem < max_copy ? rem : max_copy;
    memcpy(ptr, ctx->req_body + ctx->req_body_pos, to_copy);
    ctx->req_body_pos += to_copy;
    return to_copy;
}

static size_t zonda_write_cb(char *ptr, size_t size, size_t nmemb, void *userdata) {
    HttpsReqCtx *ctx = (HttpsReqCtx *)userdata;
    if (!ctx) return 0;
    if (ctx_check_abort(ctx)) return 0;
    if (size == 0 || nmemb == 0) return 0;
    if (nmemb > SIZE_MAX / size) {
        ctx->body_overflow = true;
        return 0;
    }
    size_t chunk = size * nmemb;
    if (chunk > ctx->max_response_bytes || ctx->resp_body_len > ctx->max_response_bytes - chunk) {
        ctx->body_overflow = true;
        return 0; // Aborts transfer immediately without allocating/buffering overflow bytes.
    }
    size_t needed = ctx->resp_body_len + chunk;
    if (needed > ctx->resp_body_cap) {
        size_t new_cap = ctx->resp_body_cap == 0 ? 4096 : ctx->resp_body_cap;
        while (new_cap < needed) {
            if (new_cap > ctx->max_response_bytes / 2) {
                new_cap = ctx->max_response_bytes;
                break;
            }
            new_cap *= 2;
        }
        if (new_cap > ctx->max_response_bytes) {
            new_cap = ctx->max_response_bytes;
        }
        if (new_cap < needed) {
            new_cap = needed;
        }
        uint8_t *nb = realloc(ctx->resp_body, new_cap);
        if (!nb) {
            ctx->oom = true;
            return 0;
        }
        ctx->resp_body = nb;
        ctx->resp_body_cap = new_cap;
    }
    memcpy(ctx->resp_body + ctx->resp_body_len, ptr, chunk);
    ctx->resp_body_len += chunk;
    return chunk;
}

static size_t zonda_header_cb(char *buffer, size_t size, size_t nitems, void *userdata) {
    HttpsReqCtx *ctx = (HttpsReqCtx *)userdata;
    if (!ctx) return 0;
    if (ctx_check_abort(ctx)) return 0;
    if (size == 0 || nitems == 0) return 0;
    if (nitems > SIZE_MAX / size) {
        ctx->header_overflow = true;
        return 0;
    }
    size_t len = size * nitems;
    if (len > MAX_CAPTURED_HEADER_BYTES || ctx->header_bytes_total > MAX_CAPTURED_HEADER_BYTES - len) {
        ctx->header_overflow = true;
        return 0;
    }

    // Trim trailing CRLF / LF.
    size_t trimmed = len;
    while (trimmed > 0 && (buffer[trimmed - 1] == '\r' || buffer[trimmed - 1] == '\n')) {
        trimmed--;
    }
    if (trimmed == 0) {
        return len;
    }

    // Status line resets captured headers (e.g. after 100 Continue).
    if (trimmed >= 5 && strncmp(buffer, "HTTP/", 5) == 0) {
        clear_captured_headers(ctx);
        ctx->header_bytes_total += len;
        return len;
    }

    // Parse "Name: Value".
    const char *colon = memchr(buffer, ':', trimmed);
    if (!colon) {
        ctx->header_bytes_total += len;
        return len;
    }
    if (ctx->header_count >= MAX_CAPTURED_HEADERS) {
        ctx->header_overflow = true;
        return 0;
    }
    size_t name_len = (size_t)(colon - buffer);
    const char *val_start = colon + 1;
    size_t val_len = trimmed - name_len - 1;
    while (val_len > 0 && (*val_start == ' ' || *val_start == '\t')) {
        val_start++;
        val_len--;
    }
    while (val_len > 0 && (val_start[val_len - 1] == ' ' || val_start[val_len - 1] == '\t')) {
        val_len--;
    }

    if (ctx->header_count == ctx->header_cap) {
        size_t new_cap = ctx->header_cap == 0 ? 16 : ctx->header_cap * 2;
        if (new_cap > MAX_CAPTURED_HEADERS) new_cap = MAX_CAPTURED_HEADERS;
        CapturedHeader *nh = realloc(ctx->headers, new_cap * sizeof(CapturedHeader));
        if (!nh) {
            ctx->oom = true;
            return 0;
        }
        ctx->headers = nh;
        ctx->header_cap = new_cap;
    }

    char *name_copy = malloc(name_len + 1);
    char *val_copy = malloc(val_len + 1);
    if (!name_copy || !val_copy) {
        free(name_copy);
        free(val_copy);
        ctx->oom = true;
        return 0;
    }
    memcpy(name_copy, buffer, name_len);
    name_copy[name_len] = '\0';
    memcpy(val_copy, val_start, val_len);
    val_copy[val_len] = '\0';

    ctx->headers[ctx->header_count].name = name_copy;
    ctx->headers[ctx->header_count].name_len = name_len;
    ctx->headers[ctx->header_count].value = val_copy;
    ctx->headers[ctx->header_count].value_len = val_len;
    ctx->header_count++;
    ctx->header_bytes_total += len;
    return len;
}

static void destroy_ctx(HttpsReqCtx *ctx) {
    if (!ctx) return;
    if (ctx->multi && ctx->easy) {
        curl_multi_remove_handle(ctx->multi, ctx->easy);
    }
    if (ctx->easy) {
        curl_easy_cleanup(ctx->easy);
    }
    if (ctx->multi) {
        curl_multi_cleanup(ctx->multi);
    }
    if (ctx->resolve_list) {
        curl_slist_free_all(ctx->resolve_list);
    }
    if (ctx->header_list) {
        for (struct curl_slist *n = ctx->header_list; n != NULL; n = n->next) {
            if (n->data) https_secure_zero(n->data, strlen(n->data));
        }
        curl_slist_free_all(ctx->header_list);
    }
    if (ctx->req_body) {
        if (ctx->req_body_len > 0) {
            https_secure_zero(ctx->req_body, ctx->req_body_len);
        }
        free(ctx->req_body);
    }
    free(ctx->resp_body);
    clear_captured_headers(ctx);
    free(ctx->headers);
    if (ctx->cancel_handle != 0) {
        zonda_https_cancel_release(ctx->cancel_handle);
    }
    free(ctx);
}

static bool is_tls_curl_code(CURLcode code) {
    switch (code) {
        case CURLE_SSL_CONNECT_ERROR:
        case CURLE_PEER_FAILED_VERIFICATION:
        case CURLE_SSL_ENGINE_NOTFOUND:
        case CURLE_SSL_ENGINE_SETFAILED:
        case CURLE_SSL_CERTPROBLEM:
        case CURLE_SSL_CIPHER:
        case CURLE_SSL_CACERT_BADFILE:
        case CURLE_SSL_SHUTDOWN_FAILED:
        case CURLE_SSL_CRL_BADFILE:
        case CURLE_SSL_ISSUER_ERROR:
        case CURLE_SSL_PINNEDPUBKEYNOTMATCH:
        case CURLE_SSL_INVALIDCERTSTATUS:
        case CURLE_SSL_CLIENTCERT:
            return true;
        default:
            return false;
    }
}

static int32_t classify_curl_result(HttpsReqCtx *ctx, CURLcode code, uint8_t *err_ptr, size_t err_cap) {
    if (ctx->cancelled) {
        set_err(err_ptr, err_cap, "HTTP request was cancelled");
        return HTTPS_ERR_CANCELLED;
    }
    if (ctx->ssrf_socket_mismatch) {
        set_err(err_ptr, err_cap, "outbound socket target did not match SSRF-validated IP address");
        return HTTPS_ERR_SSRF_BLOCKED;
    }
    if (ctx->dns_attempted) {
        set_err(err_ptr, err_cap, "unexpected secondary DNS lookup blocked by SSRF pinning");
        return HTTPS_ERR_SSRF_BLOCKED;
    }
    if (ctx->body_overflow) {
        set_err(err_ptr, err_cap, "HTTP response body exceeded maximum allowed byte size");
        return HTTPS_ERR_PAYLOAD_TOO_LARGE;
    }
    if (ctx->header_overflow) {
        set_err(err_ptr, err_cap, "HTTP response headers exceeded maximum allowed size or count");
        return HTTPS_ERR_HEADERS_TOO_LARGE;
    }
    if (ctx->oom) {
        set_err(err_ptr, err_cap, "out of memory while reading HTTP response");
        return HTTPS_ERR_OOM;
    }
    if (ctx->timed_out || code == CURLE_OPERATION_TIMEDOUT) {
        set_err(err_ptr, err_cap, "HTTP request timed out");
        return HTTPS_ERR_TIMEOUT;
    }
    if (code == CURLE_OK) {
        return HTTPS_OK;
    }

    // Use curl_easy_strerror / sanitized curl_err (never echoes request headers or query secrets).
    const char *detail = ctx->curl_err[0] != '\0' ? ctx->curl_err : curl_easy_strerror(code);
    if (is_tls_curl_code(code)) {
        char msg[512];
        snprintf(msg, sizeof(msg), "TLS verification or handshake failed: %s", detail);
        set_err(err_ptr, err_cap, msg);
        return HTTPS_ERR_TLS;
    }
    if (code == CURLE_COULDNT_CONNECT || code == CURLE_COULDNT_RESOLVE_HOST) {
        char msg[512];
        snprintf(msg, sizeof(msg), "%s connect failed: %s", ctx->is_https ? "HTTPS" : "HTTP", detail);
        set_err(err_ptr, err_cap, msg);
        return HTTPS_ERR_CONNECT;
    }
    char msg[512];
    snprintf(msg, sizeof(msg), "HTTP transfer failed: %s", detail);
    set_err(err_ptr, err_cap, msg);
    return HTTPS_ERR_TRANSPORT;
}

int32_t zonda_https_req_start(
    uint32_t is_https,
    const uint8_t *host_ptr,
    size_t host_len,
    uint16_t port,
    const uint8_t *pinned_ip_ptr,
    size_t pinned_ip_len,
    const uint8_t *path_query_ptr,
    size_t path_query_len,
    uint32_t method,
    const uint8_t *headers_blob_ptr,
    size_t headers_blob_len,
    const uint8_t *body_ptr,
    size_t body_len,
    uint32_t has_body,
    uint64_t timeout_ms,
    uint64_t max_response_bytes,
    const uint8_t *ca_pem_ptr,
    size_t ca_pem_len,
    uint64_t cancel_handle,
    uint64_t *out_handle,
    uint8_t *err_ptr,
    size_t err_cap
) {
    if (out_handle) *out_handle = 0;
    if (!ensure_curl_init()) {
        set_err(err_ptr, err_cap, "failed to initialize libcurl");
        return HTTPS_ERR_TRANSPORT;
    }
    if (!out_handle || !host_ptr || host_len == 0 || host_len > 255 || port == 0 ||
        !pinned_ip_ptr || pinned_ip_len == 0 || pinned_ip_len >= INET6_ADDRSTRLEN ||
        !path_query_ptr || path_query_len == 0 || timeout_ms == 0) {
        set_err(err_ptr, err_cap, "invalid arguments to HTTPS request");
        return HTTPS_ERR_INVALID_ARG;
    }
    if (method > HTTPS_METHOD_PUT) {
        set_err(err_ptr, err_cap, "unsupported HTTP method");
        return HTTPS_ERR_INVALID_ARG;
    }
    if (path_query_ptr[0] != '/') {
        set_err(err_ptr, err_cap, "HTTP path_and_query must start with '/'");
        return HTTPS_ERR_INVALID_ARG;
    }

    char *host = dup_cstr_checked(host_ptr, host_len);
    char *pinned_ip = dup_cstr_checked(pinned_ip_ptr, pinned_ip_len);
    char *path_query = dup_cstr_checked(path_query_ptr, path_query_len);
    if (!host || !pinned_ip || !path_query) {
        free(host);
        free(pinned_ip);
        free(path_query);
        set_err(err_ptr, err_cap, "request URL component contains forbidden control or NUL bytes");
        return HTTPS_ERR_INVALID_ARG;
    }

    HttpsReqCtx *ctx = calloc(1, sizeof(HttpsReqCtx));
    if (!ctx) {
        free(host);
        free(pinned_ip);
        free(path_query);
        set_err(err_ptr, err_cap, "out of memory allocating HTTPS context");
        return HTTPS_ERR_OOM;
    }

    ctx->is_https = (is_https != 0);
    ctx->max_response_bytes = (size_t)max_response_bytes;
    if (cancel_handle != 0) {
        uint64_t retained = zonda_https_cancel_retain(cancel_handle);
        if (retained == 0) {
            // Stale/closed cancel handle fails closed as cancelled.
            free(host);
            free(pinned_ip);
            free(path_query);
            destroy_ctx(ctx);
            set_err(err_ptr, err_cap, "HTTP request was cancelled");
            return HTTPS_ERR_CANCELLED;
        }
        uint32_t c_idx = (uint32_t)(retained & 0xFFFFU);
        ctx->cancel_handle = retained;
        ctx->cancel_atomic = &g_cancel_slots[c_idx].cancelled;
    }

    // Parse and store the exact validated IP address.
    bool pinned_is_v6 = false;
    if (inet_pton(AF_INET, pinned_ip, ctx->pinned_addr) == 1) {
        ctx->pinned_af = AF_INET;
    } else if (inet_pton(AF_INET6, pinned_ip, ctx->pinned_addr) == 1) {
        ctx->pinned_af = AF_INET6;
        pinned_is_v6 = true;
    } else {
        free(host);
        free(pinned_ip);
        free(path_query);
        destroy_ctx(ctx);
        set_err(err_ptr, err_cap, "invalid pinned IP address");
        return HTTPS_ERR_INVALID_ARG;
    }
    ctx->pinned_port_net = htons(port);

    // If `host` itself is an IP literal, ensure it matches `pinned_ip` byte-for-byte.
    bool host_is_literal = is_ip_literal(host);
    if (host_is_literal) {
        uint8_t host_addr[16];
        int host_af = 0;
        if (inet_pton(AF_INET, host, host_addr) == 1) {
            host_af = AF_INET;
        } else if (inet_pton(AF_INET6, host, host_addr) == 1) {
            host_af = AF_INET6;
        }
        size_t cmp_len = (host_af == AF_INET) ? 4 : 16;
        if (host_af != ctx->pinned_af || memcmp(host_addr, ctx->pinned_addr, cmp_len) != 0) {
            free(host);
            free(pinned_ip);
            free(path_query);
            destroy_ctx(ctx);
            set_err(err_ptr, err_cap, "host IP literal does not match validated pinned IP");
            return HTTPS_ERR_SSRF_BLOCKED;
        }
    }

    // Build URL: `<scheme>://<host_fmt>:<port><path_and_query>`.
    bool host_needs_brackets = (strchr(host, ':') != NULL);
    size_t url_cap = 16 + host_len + 16 + path_query_len + 4;
    char *url = malloc(url_cap);
    if (!url) {
        free(host);
        free(pinned_ip);
        free(path_query);
        destroy_ctx(ctx);
        set_err(err_ptr, err_cap, "out of memory building URL");
        return HTTPS_ERR_OOM;
    }
    if (host_needs_brackets) {
        snprintf(url, url_cap, "%s://[%s]:%u%s", ctx->is_https ? "https" : "http", host, (unsigned)port, path_query);
    } else {
        snprintf(url, url_cap, "%s://%s:%u%s", ctx->is_https ? "https" : "http", host, (unsigned)port, path_query);
    }

    // Build `CURLOPT_RESOLVE` entry pinning `host:port:pinned_ip` unconditionally
    // (even for IP literals, so libcurl hits its resolve cache and never invokes the resolver).
    {
        char resolve_entry[512];
        const char *h_open = host_needs_brackets ? "[" : "";
        const char *h_close = host_needs_brackets ? "]" : "";
        const char *ip_open = pinned_is_v6 ? "[" : "";
        const char *ip_close = pinned_is_v6 ? "]" : "";
        snprintf(
            resolve_entry,
            sizeof(resolve_entry),
            "+%s%s%s:%u:%s%s%s",
            h_open, host, h_close,
            (unsigned)port,
            ip_open, pinned_ip, ip_close
        );
        ctx->resolve_list = curl_slist_append(NULL, resolve_entry);
        if (!ctx->resolve_list) {
            free(url);
            free(host);
            free(pinned_ip);
            free(path_query);
            destroy_ctx(ctx);
            set_err(err_ptr, err_cap, "out of memory building CURLOPT_RESOLVE list");
            return HTTPS_ERR_OOM;
        }
    }

    free(host);
    free(pinned_ip);
    free(path_query);

    // Parse NUL-separated header lines into `CURLOPT_HTTPHEADER`.
    // Always disable `Expect: 100-continue` so POST/PUT never stall 1s on servers without 100-continue.
    ctx->header_list = curl_slist_append(NULL, "Expect:");
    if (!ctx->header_list) {
        free(url);
        destroy_ctx(ctx);
        set_err(err_ptr, err_cap, "out of memory building HTTP headers");
        return HTTPS_ERR_OOM;
    }

    if (headers_blob_len > 0 && headers_blob_ptr) {
        size_t pos = 0;
        while (pos < headers_blob_len) {
            const uint8_t *nul = memchr(headers_blob_ptr + pos, '\0', headers_blob_len - pos);
            size_t line_len = nul ? (size_t)(nul - (headers_blob_ptr + pos)) : (headers_blob_len - pos);
            if (line_len > 0) {
                char *line = dup_cstr_checked(headers_blob_ptr + pos, line_len);
                if (!line) {
                    free(url);
                    destroy_ctx(ctx);
                    set_err(err_ptr, err_cap, "HTTP header contains forbidden CR/LF/NUL characters");
                    return HTTPS_ERR_INVALID_ARG;
                }
                struct curl_slist *next = curl_slist_append(ctx->header_list, line);
                https_secure_zero(line, line_len);
                free(line);
                if (!next) {
                    free(url);
                    destroy_ctx(ctx);
                    set_err(err_ptr, err_cap, "out of memory appending HTTP header");
                    return HTTPS_ERR_OOM;
                }
                ctx->header_list = next;
            }
            if (!nul) break;
            pos += line_len + 1;
        }
    }

    // Copy request body if supplied.
    if (has_body != 0 && body_len > 0 && body_ptr) {
        ctx->req_body = malloc(body_len);
        if (!ctx->req_body) {
            free(url);
            destroy_ctx(ctx);
            set_err(err_ptr, err_cap, "out of memory copying request body");
            return HTTPS_ERR_OOM;
        }
        memcpy(ctx->req_body, body_ptr, body_len);
        ctx->req_body_len = body_len;
    }

    ctx->easy = curl_easy_init();
    ctx->multi = curl_multi_init();
    if (!ctx->easy || !ctx->multi) {
        free(url);
        destroy_ctx(ctx);
        set_err(err_ptr, err_cap, "failed to create libcurl handles");
        return HTTPS_ERR_OOM;
    }

    CURLcode sc = CURLE_OK;
    #define SETOPT(opt, val) do { sc = curl_easy_setopt(ctx->easy, (opt), (val)); if (sc != CURLE_OK) goto opt_err; } while (0)

    SETOPT(CURLOPT_URL, url);
    SETOPT(CURLOPT_ERRORBUFFER, ctx->curl_err);
    SETOPT(CURLOPT_NOSIGNAL, 1L);
    SETOPT(CURLOPT_HTTP_VERSION, (long)CURL_HTTP_VERSION_1_1);

    // Protocol, redirect, proxy, and connection-reuse lockdown.
    SETOPT(CURLOPT_PROTOCOLS_STR, ctx->is_https ? "https" : "http");
    SETOPT(CURLOPT_REDIR_PROTOCOLS_STR, ctx->is_https ? "https" : "http");
    SETOPT(CURLOPT_FOLLOWLOCATION, 0L);
    SETOPT(CURLOPT_MAXREDIRS, 0L);
    SETOPT(CURLOPT_PROXY, "");
    SETOPT(CURLOPT_NOPROXY, "*");
    SETOPT(CURLOPT_FORBID_REUSE, 1L);
    SETOPT(CURLOPT_FRESH_CONNECT, 1L);
    SETOPT(CURLOPT_NETRC, (long)CURL_NETRC_IGNORED);

    // DNS pinning + anti-rebinding socket gate.
    if (ctx->resolve_list) {
        SETOPT(CURLOPT_RESOLVE, ctx->resolve_list);
    }
    SETOPT(CURLOPT_RESOLVER_START_FUNCTION, zonda_block_dns_resolver);
    SETOPT(CURLOPT_RESOLVER_START_DATA, ctx);
    SETOPT(CURLOPT_OPENSOCKETFUNCTION, zonda_pinned_opensocket);
    SETOPT(CURLOPT_OPENSOCKETDATA, ctx);

    // Strict TLS certificate & hostname verification.
    if (ctx->is_https) {
        SETOPT(CURLOPT_SSL_VERIFYPEER, 1L);
        SETOPT(CURLOPT_SSL_VERIFYHOST, 2L);
        SETOPT(CURLOPT_SSLVERSION, (long)CURL_SSLVERSION_TLSv1_2);
        if (ca_pem_len > 0 && ca_pem_ptr) {
            // Isolate trust strictly to the caller-provided PEM CA bundle (no system CA fallback).
            SETOPT(CURLOPT_CAINFO, NULL);
            SETOPT(CURLOPT_CAPATH, NULL);
            struct curl_blob blob;
            blob.data = (void *)ca_pem_ptr;
            blob.len = ca_pem_len;
            blob.flags = CURL_BLOB_COPY;
            SETOPT(CURLOPT_CAINFO_BLOB, &blob);
        }
    }

    // Timeouts (monotonic deadline enforced in addition to libcurl timers).
    long curl_timeout_ms = timeout_ms > (uint64_t)LONG_MAX ? LONG_MAX : (long)timeout_ms;
    SETOPT(CURLOPT_CONNECTTIMEOUT_MS, curl_timeout_ms);
    SETOPT(CURLOPT_TIMEOUT_MS, curl_timeout_ms);

    // Progress / cancellation / write / header callbacks.
    SETOPT(CURLOPT_NOPROGRESS, 0L);
    SETOPT(CURLOPT_XFERINFOFUNCTION, zonda_xferinfo_cb);
    SETOPT(CURLOPT_XFERINFODATA, ctx);
    SETOPT(CURLOPT_WRITEFUNCTION, zonda_write_cb);
    SETOPT(CURLOPT_WRITEDATA, ctx);
    SETOPT(CURLOPT_HEADERFUNCTION, zonda_header_cb);
    SETOPT(CURLOPT_HEADERDATA, ctx);

    // Method & request body.
    SETOPT(CURLOPT_HTTPHEADER, ctx->header_list);
    if (method == HTTPS_METHOD_GET) {
        SETOPT(CURLOPT_HTTPGET, 1L);
    } else if (method == HTTPS_METHOD_POST) {
        SETOPT(CURLOPT_POST, 1L);
        SETOPT(CURLOPT_POSTFIELDS, ctx->req_body ? (const char *)ctx->req_body : "");
        SETOPT(CURLOPT_POSTFIELDSIZE_LARGE, (curl_off_t)ctx->req_body_len);
    } else {
        // PUT via CURLOPT_UPLOAD + READFUNCTION + INFILESIZE_LARGE (exact Content-Length).
        SETOPT(CURLOPT_UPLOAD, 1L);
        SETOPT(CURLOPT_READFUNCTION, zonda_read_cb);
        SETOPT(CURLOPT_READDATA, ctx);
        SETOPT(CURLOPT_INFILESIZE_LARGE, (curl_off_t)ctx->req_body_len);
    }

    #undef SETOPT

    // Wipe URL string before freeing (may contain presigned download query tokens).
    https_secure_zero(url, strlen(url));
    free(url);
    url = NULL;

    // Set monotonic deadline right before adding to multi handle.
    ctx->deadline_ns = deadline_after_ms(timeout_ms);

    CURLMcode mc = curl_multi_add_handle(ctx->multi, ctx->easy);
    if (mc != CURLM_OK) {
        destroy_ctx(ctx);
        set_err(err_ptr, err_cap, "failed to attach request to curl_multi");
        return HTTPS_ERR_TRANSPORT;
    }

    *out_handle = (uint64_t)(uintptr_t)ctx;
    return HTTPS_OK;

opt_err:
    if (url) {
        https_secure_zero(url, strlen(url));
        free(url);
    }
    destroy_ctx(ctx);
    char msg[256];
    snprintf(msg, sizeof(msg), "failed to configure libcurl option: %s", curl_easy_strerror(sc));
    set_err(err_ptr, err_cap, msg);
    return HTTPS_ERR_TRANSPORT;
}

int32_t zonda_https_req_poll(
    uint64_t handle,
    uint32_t wait_ms,
    uint32_t *out_done,
    uint8_t *err_ptr,
    size_t err_cap
) {
    if (out_done) *out_done = 0;
    if (handle == 0 || !out_done) {
        set_err(err_ptr, err_cap, "invalid HTTPS request handle");
        return HTTPS_ERR_INVALID_ARG;
    }
    HttpsReqCtx *ctx = (HttpsReqCtx *)(uintptr_t)handle;
    if (ctx->done) {
        *out_done = 1;
        return HTTPS_OK;
    }
    if (ctx_check_abort(ctx)) {
        ctx->done = true;
        *out_done = 1;
        return classify_curl_result(ctx, CURLE_ABORTED_BY_CALLBACK, err_ptr, err_cap);
    }

    int running = 0;
    CURLMcode mc = curl_multi_perform(ctx->multi, &running);
    if (mc != CURLM_OK) {
        ctx->done = true;
        *out_done = 1;
        set_err(err_ptr, err_cap, curl_multi_strerror(mc));
        return HTTPS_ERR_TRANSPORT;
    }

    if (running > 0) {
        if (ctx_check_abort(ctx)) {
            ctx->done = true;
            *out_done = 1;
            return classify_curl_result(ctx, CURLE_ABORTED_BY_CALLBACK, err_ptr, err_cap);
        }
        // Bound poll wait by remaining monotonic deadline.
        uint64_t now = monotonic_now_ns();
        int effective_wait = (int)(wait_ms > 1000 ? 1000 : wait_ms);
        if (ctx->deadline_ns > 0) {
            if (now >= ctx->deadline_ns) {
                ctx->timed_out = true;
                ctx->done = true;
                *out_done = 1;
                return classify_curl_result(ctx, CURLE_OPERATION_TIMEDOUT, err_ptr, err_cap);
            }
            uint64_t rem_ms = (ctx->deadline_ns - now + 999999ULL) / 1000000ULL;
            if (rem_ms < (uint64_t)effective_wait) {
                effective_wait = (int)rem_ms;
            }
        }
        if (effective_wait > 0) {
            mc = curl_multi_poll(ctx->multi, NULL, 0, effective_wait, NULL);
            if (mc != CURLM_OK) {
                ctx->done = true;
                *out_done = 1;
                set_err(err_ptr, err_cap, curl_multi_strerror(mc));
                return HTTPS_ERR_TRANSPORT;
            }
        }
        // Drive state machine once more after wakeup.
        mc = curl_multi_perform(ctx->multi, &running);
        if (mc != CURLM_OK) {
            ctx->done = true;
            *out_done = 1;
            set_err(err_ptr, err_cap, curl_multi_strerror(mc));
            return HTTPS_ERR_TRANSPORT;
        }
    }

    if (running > 0) {
        if (ctx_check_abort(ctx)) {
            ctx->done = true;
            *out_done = 1;
            return classify_curl_result(ctx, CURLE_ABORTED_BY_CALLBACK, err_ptr, err_cap);
        }
        return HTTPS_OK; // Still in progress (`*out_done == 0`).
    }

    // Transfer finished: inspect CURLcode and HTTP status.
    ctx->done = true;
    *out_done = 1;
    CURLcode result = CURLE_OK;
    int msgs_left = 0;
    CURLMsg *msg = NULL;
    while ((msg = curl_multi_info_read(ctx->multi, &msgs_left)) != NULL) {
        if (msg->msg == CURLMSG_DONE && msg->easy_handle == ctx->easy) {
            result = msg->data.result;
        }
    }
    if (result == CURLE_OK) {
        long code = 0;
        if (curl_easy_getinfo(ctx->easy, CURLINFO_RESPONSE_CODE, &code) == CURLE_OK) {
            ctx->http_status = code;
        }
    }
    return classify_curl_result(ctx, result, err_ptr, err_cap);
}

uint16_t zonda_https_req_status(uint64_t handle) {
    if (handle == 0) return 0;
    HttpsReqCtx *ctx = (HttpsReqCtx *)(uintptr_t)handle;
    if (ctx->http_status < 0 || ctx->http_status > 65535) return 0;
    return (uint16_t)ctx->http_status;
}

uint64_t zonda_https_req_body_len(uint64_t handle) {
    if (handle == 0) return 0;
    HttpsReqCtx *ctx = (HttpsReqCtx *)(uintptr_t)handle;
    return (uint64_t)ctx->resp_body_len;
}

uint64_t zonda_https_req_copy_body(uint64_t handle, uint8_t *dst_ptr, size_t dst_cap) {
    if (handle == 0 || !dst_ptr || dst_cap == 0) return 0;
    HttpsReqCtx *ctx = (HttpsReqCtx *)(uintptr_t)handle;
    size_t n = ctx->resp_body_len < dst_cap ? ctx->resp_body_len : dst_cap;
    if (n > 0) {
        memcpy(dst_ptr, ctx->resp_body, n);
    }
    return (uint64_t)n;
}

uint64_t zonda_https_req_header_count(uint64_t handle) {
    if (handle == 0) return 0;
    HttpsReqCtx *ctx = (HttpsReqCtx *)(uintptr_t)handle;
    return (uint64_t)ctx->header_count;
}

int32_t zonda_https_req_copy_header(
    uint64_t handle,
    uint64_t idx,
    uint8_t *name_ptr,
    size_t name_cap,
    uint8_t *val_ptr,
    size_t val_cap,
    uint64_t *out_name_len,
    uint64_t *out_val_len
) {
    if (out_name_len) *out_name_len = 0;
    if (out_val_len) *out_val_len = 0;
    if (handle == 0 || !out_name_len || !out_val_len) return HTTPS_ERR_INVALID_ARG;
    HttpsReqCtx *ctx = (HttpsReqCtx *)(uintptr_t)handle;
    if (idx >= ctx->header_count) return HTTPS_ERR_INVALID_ARG;
    const CapturedHeader *h = &ctx->headers[idx];
    size_t nlen = h->name_len < name_cap ? h->name_len : name_cap;
    size_t vlen = h->value_len < val_cap ? h->value_len : val_cap;
    if (name_ptr && nlen > 0) memcpy(name_ptr, h->name, nlen);
    if (val_ptr && vlen > 0) memcpy(val_ptr, h->value, vlen);
    *out_name_len = (uint64_t)nlen;
    *out_val_len = (uint64_t)vlen;
    return HTTPS_OK;
}

void zonda_https_req_destroy(uint64_t handle) {
    if (handle == 0) return;
    HttpsReqCtx *ctx = (HttpsReqCtx *)(uintptr_t)handle;
    destroy_ctx(ctx);
}
