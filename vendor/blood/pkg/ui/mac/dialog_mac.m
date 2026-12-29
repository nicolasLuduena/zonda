// macOS native desktop dialog, URL open, and file reveal integration (pkg/ui/mac/dialog_mac.m):
// - Non-blocking NSOpenPanel / NSSavePanel parented to the shell's NSWindow.
// - Strict RFC 3986 http:// / https:// validation + NSWorkspace openURL:.
// - Regular non-symlink file validation + NSWorkspace activateFileViewerSelectingURLs:.
// - Notification stub returning DLG_ERR_UNSUPPORTED (-1).
#if !__has_feature(objc_arc)
#error "pkg/ui/mac requires -fobjc-arc"
#endif
#import <AppKit/AppKit.h>
#import <ImageIO/ImageIO.h>
#import <UniformTypeIdentifiers/UniformTypeIdentifiers.h>
#include "ui_abi.h"
#include <errno.h>
#include <pthread.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <time.h>

#define DLG_OK               0
#define DLG_CANCELLED        1
#define DLG_PENDING          2
#define DLG_ERR_UNSUPPORTED (-1)
#define DLG_ERR_INVALID_URL (-2)
#define DLG_ERR_INVALID_ARG (-3)
#define DLG_ERR_FAILED      (-4)
#define DLG_ERR_NO_PORTAL   (-5)
#define DLG_ERR_BUSY        (-6)
#define DLG_ERR_CLOSED      (-7)

#define DLG_OPEN_FILES      1u
#define DLG_OPEN_DIRS       2u
#define DLG_OPEN_MULTI      4u

#define DLG_MAX_INPUT_BYTES  ((uint64_t)1048576u)
#define DLG_MAX_URL_BYTES    ((uint64_t)65536u)
#define DLG_MAX_RESULT_BYTES ((uint64_t)16777216u)
#define DLG_MAX_EXTS         64u
#define DLG_RESULT_SLOTS     64u
#define DLG_ACTIVE_SLOTS     (UI_MAX_WINDOWS + 1u)

// ---- Shared strict validation (matching linux/dialog_linux.c) ----

static bool dlg_valid_utf8(const uint8_t *p, size_t n) {
    size_t i = 0u;
    while (i < n) {
        uint8_t b0 = p[i];
        if (b0 < 0x80u) {
            i += 1u;
        } else if (b0 >= 0xC2u && b0 <= 0xDFu) {
            if (i + 1u >= n || (p[i + 1u] & 0xC0u) != 0x80u) return false;
            i += 2u;
        } else if (b0 >= 0xE0u && b0 <= 0xEFu) {
            if (i + 2u >= n) return false;
            uint8_t b1 = p[i + 1u], b2 = p[i + 2u];
            if ((b1 & 0xC0u) != 0x80u || (b2 & 0xC0u) != 0x80u) return false;
            if (b0 == 0xE0u && b1 < 0xA0u) return false;
            if (b0 == 0xEDu && b1 >= 0xA0u) return false;
            i += 3u;
        } else if (b0 >= 0xF0u && b0 <= 0xF4u) {
            if (i + 3u >= n) return false;
            uint8_t b1 = p[i + 1u], b2 = p[i + 2u], b3 = p[i + 3u];
            if ((b1 & 0xC0u) != 0x80u || (b2 & 0xC0u) != 0x80u || (b3 & 0xC0u) != 0x80u) return false;
            if (b0 == 0xF0u && b1 < 0x90u) return false;
            if (b0 == 0xF4u && b1 > 0x8Fu) return false;
            i += 4u;
        } else {
            return false;
        }
    }
    return true;
}

static bool dlg_copy_opt_utf8(const uint8_t *ptr, uint64_t len, uint64_t max_len, char **out) {
    *out = NULL;
    if (len == 0uLL) return true;
    if (!ptr || len > max_len || len >= (uint64_t)SIZE_MAX) return false;
    size_t n = (size_t)len;
    if (memchr(ptr, 0, n) != NULL || !dlg_valid_utf8(ptr, n)) return false;
    char *s = (char *)malloc(n + 1u);
    if (!s) return false;
    memcpy(s, ptr, n);
    s[n] = '\0';
    *out = s;
    return true;
}

static bool dlg_valid_default_name(const char *name) {
    if (!name || name[0] == '\0') return true;
    if (strcmp(name, ".") == 0 || strcmp(name, "..") == 0) return false;
    for (const uint8_t *p = (const uint8_t *)name; *p; p++) {
        if (*p < 0x20u || *p == 0x7Fu || *p == (uint8_t)'/' || *p == (uint8_t)'\\') return false;
    }
    return true;
}

static int dlg_hex_val(uint8_t b) {
    if (b >= (uint8_t)'0' && b <= (uint8_t)'9') return (int)(b - (uint8_t)'0');
    if (b >= (uint8_t)'a' && b <= (uint8_t)'f') return (int)(b - (uint8_t)'a' + 10);
    if (b >= (uint8_t)'A' && b <= (uint8_t)'F') return (int)(b - (uint8_t)'A' + 10);
    return -1;
}

static bool dlg_ascii_iprefix(const uint8_t *p, size_t n, const char *lit, size_t lit_len) {
    if (n < lit_len) return false;
    for (size_t i = 0u; i < lit_len; i++) {
        uint8_t a = p[i];
        uint8_t b = (uint8_t)lit[i];
        if (a >= (uint8_t)'A' && a <= (uint8_t)'Z') a = (uint8_t)(a + 32u);
        if (a != b) return false;
    }
    return true;
}

static bool dlg_is_reg_name_char(uint8_t b) {
    if ((b >= (uint8_t)'a' && b <= (uint8_t)'z') || (b >= (uint8_t)'A' && b <= (uint8_t)'Z') ||
        (b >= (uint8_t)'0' && b <= (uint8_t)'9')) return true;
    switch (b) {
        case '-': case '.': case '_': case '~':
        case '!': case '$': case '&': case '\'':
        case '(': case ')': case '*': case '+':
        case ',': case ';': case '=':
            return true;
        default:
            return false;
    }
}

static bool dlg_is_forbidden_host_byte(uint8_t b) {
    if (b <= 0x20u || b == 0x7Fu) return true;
    switch (b) {
        case '#': case '/': case ':': case '<': case '>':
        case '?': case '@': case '[': case '\\': case ']':
        case '^': case '|':
            return true;
        default:
            return false;
    }
}

static bool dlg_scan_pct(const uint8_t *p, size_t i, size_t end, uint8_t *out) {
    if (i + 2u >= end) return false;
    int hi = dlg_hex_val(p[i + 1u]);
    int lo = dlg_hex_val(p[i + 2u]);
    if (hi < 0 || lo < 0) return false;
    *out = (uint8_t)((hi << 4) | lo);
    return true;
}

static bool dlg_scan_ipv6(const uint8_t *p, size_t start, size_t end) {
    bool seen_dc = false;
    size_t groups = 0u;
    size_t i = start;
    if (i < end && p[i] == (uint8_t)':') {
        if (i + 1u >= end || p[i + 1u] != (uint8_t)':') return false;
        seen_dc = true;
        i += 2u;
        if (i == end) return true;
    }
    while (i < end) {
        size_t d = 0u;
        size_t gstart = i;
        while (i < end && dlg_hex_val(p[i]) >= 0) { d++; i++; }
        if (i < end && p[i] == (uint8_t)'.') {
            size_t j = gstart;
            size_t octets = 0u;
            while (j < end && octets < 4u) {
                uint32_t val = 0u;
                size_t digits = 0u;
                while (j < end && p[j] >= (uint8_t)'0' && p[j] <= (uint8_t)'9') {
                    if (digits > 0u && val == 0u) return false;
                    val = val * 10u + (uint32_t)(p[j] - (uint8_t)'0');
                    if (val > 255u) return false;
                    digits++;
                    j++;
                }
                if (digits == 0u) return false;
                octets++;
                if (octets < 4u) {
                    if (j >= end || p[j] != (uint8_t)'.') return false;
                    j++;
                }
            }
            if (octets != 4u || j != end) return false;
            groups += 2u;
            break;
        }
        if (d == 0u || d > 4u) return false;
        groups++;
        if (i == end) break;
        if (p[i] != (uint8_t)':') return false;
        i++;
        if (i == end) return false;
        if (p[i] == (uint8_t)':') {
            if (seen_dc) return false;
            seen_dc = true;
            i++;
            if (i == end) break;
        }
    }
    return seen_dc ? (groups < 8u) : (groups == 8u);
}

static bool dlg_validate_http_url(const uint8_t *url, uint64_t len) {
    if (!url || len == 0uLL || len > DLG_MAX_URL_BYTES) return false;
    size_t n = (size_t)len;
    if (memchr(url, 0, n) != NULL || !dlg_valid_utf8(url, n)) return false;
    for (size_t i = 0u; i < n; i++) {
        if (url[i] <= 0x20u || url[i] == 0x7Fu) return false;
    }
    size_t pos = 0u;
    if (dlg_ascii_iprefix(url, n, "http://", 7u)) pos = 7u;
    else if (dlg_ascii_iprefix(url, n, "https://", 8u)) pos = 8u;
    else return false;

    size_t auth_end = pos;
    while (auth_end < n && url[auth_end] != (uint8_t)'/' && url[auth_end] != (uint8_t)'?' && url[auth_end] != (uint8_t)'#') {
        if (url[auth_end] == (uint8_t)'\\') return false;
        auth_end++;
    }
    if (auth_end == pos) return false;

    size_t host_start = pos;
    for (size_t i = pos; i < auth_end; i++) {
        if (url[i] == (uint8_t)'@') return false; // reject userinfo@
    }
    size_t host_end = auth_end;
    if (url[host_start] == (uint8_t)'[') {
        size_t close = host_start + 1u;
        while (close < auth_end && url[close] != (uint8_t)']') close++;
        if (close >= auth_end || !dlg_scan_ipv6(url, host_start + 1u, close)) return false;
        host_end = close + 1u;
        if (host_end < auth_end) {
            if (url[host_end] != (uint8_t)':') return false;
            size_t pstart = host_end + 1u;
            if (pstart >= auth_end) return false;
            uint32_t port = 0u;
            for (size_t i = pstart; i < auth_end; i++) {
                if (url[i] < (uint8_t)'0' || url[i] > (uint8_t)'9') return false;
                port = port * 10u + (uint32_t)(url[i] - (uint8_t)'0');
                if (port > 65535u) return false;
            }
            if (port == 0u) return false;
        }
    } else {
        size_t colon = auth_end;
        for (size_t i = host_start; i < auth_end; i++) {
            if (url[i] == (uint8_t)':') { colon = i; break; }
        }
        host_end = colon;
        if (host_end == host_start) return false;
        for (size_t i = host_start; i < host_end; ) {
            if (url[i] == (uint8_t)'%') {
                uint8_t dec = 0u;
                if (!dlg_scan_pct(url, i, host_end, &dec) || dlg_is_forbidden_host_byte(dec)) return false;
                i += 3u;
            } else {
                if (url[i] < 0x80u && !dlg_is_reg_name_char(url[i])) return false;
                i++;
            }
        }
        if (colon < auth_end) {
            size_t pstart = colon + 1u;
            if (pstart >= auth_end) return false;
            uint32_t port = 0u;
            for (size_t i = pstart; i < auth_end; i++) {
                if (url[i] < (uint8_t)'0' || url[i] > (uint8_t)'9') return false;
                port = port * 10u + (uint32_t)(url[i] - (uint8_t)'0');
                if (port > 65535u) return false;
            }
            if (port == 0u) return false;
        }
    }
    for (size_t i = auth_end; i < n; i++) {
        if (url[i] == (uint8_t)'%') {
            uint8_t dec = 0u;
            if (!dlg_scan_pct(url, i, n, &dec)) return false;
            i += 2u;
        } else if (url[i] == (uint8_t)'\\') {
            return false;
        }
    }
    return true;
}

static bool dlg_validate_reveal_path(const uint8_t *path, uint64_t len) {
    if (!path || len == 0uLL || len > DLG_MAX_INPUT_BYTES) return false;
    size_t n = (size_t)len;
    if (memchr(path, 0, n) != NULL || !dlg_valid_utf8(path, n)) return false;
    if (path[0] != (uint8_t)'/') return false;
    size_t i = 0u;
    while (i < n) {
        while (i < n && path[i] == (uint8_t)'/') i++;
        size_t s = i;
        while (i < n && path[i] != (uint8_t)'/') i++;
        size_t seg = i - s;
        if (seg == 2u && path[s] == (uint8_t)'.' && path[s + 1u] == (uint8_t)'.') return false;
    }
    return true;
}

static bool dlg_parse_extensions(const uint8_t *ptr, uint64_t len, NSMutableArray<NSString *> **out_exts) {
    *out_exts = nil;
    if (len == 0uLL) return true;
    if (!ptr || len > DLG_MAX_INPUT_BYTES || len >= (uint64_t)SIZE_MAX) return false;
    size_t n = (size_t)len;
    if (memchr(ptr, 0, n) != NULL || !dlg_valid_utf8(ptr, n)) return false;
    NSMutableArray<NSString *> *arr = [NSMutableArray array];
    size_t start = 0u;
    while (start <= n) {
        size_t end = start;
        while (end < n && ptr[end] != (uint8_t)'\n') end++;
        size_t seg = end - start;
        if (seg == 0u || seg > 64u || arr.count >= DLG_MAX_EXTS) return false;
        for (size_t i = start; i < end; i++) {
            uint8_t b = ptr[i];
            if (b <= 0x20u || b == 0x7Fu || b == (uint8_t)'.' || b == (uint8_t)'/' ||
                b == (uint8_t)'\\' || b == (uint8_t)'*' || b == (uint8_t)'?' ||
                b == (uint8_t)'[' || b == (uint8_t)']') {
                return false;
            }
        }
        NSString *s = [[NSString alloc] initWithBytes:ptr + start length:seg encoding:NSUTF8StringEncoding];
        if (!s) return false;
        [arr addObject:s];
        if (end == n) break;
        start = end + 1u;
    }
    *out_exts = arr;
    return true;
}

// ---- ABA-safe result token table & active dialog state ----

typedef struct {
    bool     used;
    uint32_t gen;
    uint8_t *bytes;
    size_t   len;
} MacResultSlot;

typedef enum {
    MAC_DLG_IDLE = 0,
    MAC_DLG_PENDING = 1,
    MAC_DLG_DONE = 2,
} MacDlgState;

typedef struct {
    bool         used;
    uint64_t     host;
    uint64_t     seq;
    MacDlgState  state;
    int32_t      status;
    uint8_t     *result_bytes;
    size_t       result_len;
} MacActiveDialog;

static pthread_mutex_t g_mac_dlg_mu = PTHREAD_MUTEX_INITIALIZER;
static MacResultSlot   g_mac_results[DLG_RESULT_SLOTS];
static MacActiveDialog g_mac_active[DLG_ACTIVE_SLOTS];
static __strong NSSavePanel *g_mac_panels[DLG_ACTIVE_SLOTS];
static uint64_t        g_mac_dlg_seq = 1uLL;
static bool            g_mac_hook_installed = false;

static void mac_run_on_main(dispatch_block_t block) {
    if ([NSThread isMainThread]) {
        block();
    } else {
        dispatch_sync(dispatch_get_main_queue(), block);
    }
}

static bool mac_result_store(uint8_t *bytes, size_t len, uint64_t *out_token, uint64_t *out_len) {
    *out_token = 0uLL;
    *out_len = 0uLL;
    if (!bytes || len == 0u || len > DLG_MAX_RESULT_BYTES) {
        free(bytes);
        return false;
    }
    pthread_mutex_lock(&g_mac_dlg_mu);
    for (uint32_t i = 0u; i < DLG_RESULT_SLOTS; i++) {
        if (!g_mac_results[i].used) {
            g_mac_results[i].gen++;
            if (g_mac_results[i].gen == 0u) g_mac_results[i].gen = 1u;
            g_mac_results[i].used = true;
            g_mac_results[i].bytes = bytes;
            g_mac_results[i].len = len;
            *out_token = ((uint64_t)g_mac_results[i].gen << 32) | (uint64_t)(i + 1u);
            *out_len = (uint64_t)len;
            pthread_mutex_unlock(&g_mac_dlg_mu);
            return true;
        }
    }
    pthread_mutex_unlock(&g_mac_dlg_mu);
    free(bytes);
    return false;
}

static MacActiveDialog *mac_dlg_find_locked(uint64_t host) {
    for (uint32_t i = 0u; i < DLG_ACTIVE_SLOTS; i++) {
        if (g_mac_active[i].used && g_mac_active[i].host == host) return &g_mac_active[i];
    }
    return NULL;
}

static void mac_dlg_on_shell_close(uint64_t host) {
    NSSavePanel *panel = nil;
    pthread_mutex_lock(&g_mac_dlg_mu);
    MacActiveDialog *d = mac_dlg_find_locked(host);
    if (d) {
        size_t idx = (size_t)(d - g_mac_active);
        panel = g_mac_panels[idx];
        g_mac_panels[idx] = nil;
        free(d->result_bytes);
        d->result_bytes = NULL;
        d->result_len = 0u;
        d->used = false;
        d->state = MAC_DLG_IDLE;
    }
    pthread_mutex_unlock(&g_mac_dlg_mu);
    if (panel) {
        mac_run_on_main(^{
            @autoreleasepool {
                [panel cancel:nil];
            }
        });
    }
}

static void mac_ensure_close_hook(void) {
    pthread_mutex_lock(&g_mac_dlg_mu);
    if (!g_mac_hook_installed) {
        g_mac_hook_installed = true;
        ui_mac_dialog_set_close_hook(mac_dlg_on_shell_close);
    }
    pthread_mutex_unlock(&g_mac_dlg_mu);
}

static void mac_finish_panel(uint64_t host, uint64_t seq, NSModalResponse resp, NSArray<NSURL *> *urls) {
    int32_t status = DLG_CANCELLED;
    uint8_t *buf = NULL;
    size_t len = 0u;

    if (resp == NSModalResponseOK && urls && urls.count > 0) {
        size_t total = 0u;
        bool ok = true;
        for (NSUInteger i = 0; i < urls.count; i++) {
            NSURL *u = urls[i];
            if (!u || !u.isFileURL || !u.path || u.path.length == 0) { ok = false; break; }
            const char *utf8 = u.path.UTF8String;
            if (!utf8 || utf8[0] == '\0') { ok = false; break; }
            size_t plen = strlen(utf8);
            size_t add = (i > 0 ? 1u : 0u) + plen;
            if (add > DLG_MAX_RESULT_BYTES || total > DLG_MAX_RESULT_BYTES - add) { ok = false; break; }
            total += add;
        }
        if (ok && total > 0u) {
            buf = (uint8_t *)malloc(total);
            if (buf) {
                size_t off = 0u;
                for (NSUInteger i = 0; i < urls.count; i++) {
                    if (i > 0) buf[off++] = 0u;
                    const char *utf8 = urls[i].path.UTF8String;
                    size_t plen = strlen(utf8);
                    memcpy(buf + off, utf8, plen);
                    off += plen;
                }
                len = off;
                status = DLG_OK;
            } else {
                status = DLG_ERR_FAILED;
            }
        } else {
            status = DLG_ERR_FAILED;
        }
    }

    pthread_mutex_lock(&g_mac_dlg_mu);
    MacActiveDialog *d = mac_dlg_find_locked(host);
    if (d && d->seq == seq && d->state == MAC_DLG_PENDING) {
        size_t idx = (size_t)(d - g_mac_active);
        d->state = MAC_DLG_DONE;
        d->status = status;
        d->result_bytes = buf;
        d->result_len = len;
        g_mac_panels[idx] = nil;
        buf = NULL;
    }
    pthread_mutex_unlock(&g_mac_dlg_mu);
    free(buf);
}

static int32_t mac_start_dialog(
    uint64_t host, bool is_save,
    const uint8_t *title, uint64_t title_len,
    const uint8_t *prompt, uint64_t prompt_len,
    const uint8_t *dir, uint64_t dir_len,
    const uint8_t *default_name, uint64_t default_name_len,
    const uint8_t *exts_nl, uint64_t exts_nl_len,
    uint32_t flags
) {
    mac_ensure_close_hook();
    if (!is_save) {
        bool want_files = (flags & DLG_OPEN_FILES) != 0u;
        bool want_dirs = (flags & DLG_OPEN_DIRS) != 0u;
        if ((flags & ~(DLG_OPEN_FILES | DLG_OPEN_DIRS | DLG_OPEN_MULTI)) != 0u) return DLG_ERR_INVALID_ARG;
        if (!want_files && !want_dirs) return DLG_ERR_INVALID_ARG;
        if (want_files && want_dirs) return DLG_ERR_UNSUPPORTED;
    }
    if (host != 0uLL && !ui_mac_shell_alive(host)) return DLG_ERR_CLOSED;

    char *s_title = NULL, *s_prompt = NULL, *s_dir = NULL, *s_name = NULL;
    NSMutableArray<NSString *> *exts = nil;
    int32_t rc = DLG_ERR_INVALID_ARG;

    @autoreleasepool {
        if (!dlg_copy_opt_utf8(title, title_len, DLG_MAX_INPUT_BYTES, &s_title)) goto out;
        if (!dlg_copy_opt_utf8(prompt, prompt_len, DLG_MAX_INPUT_BYTES, &s_prompt)) goto out;
        if (!dlg_copy_opt_utf8(dir, dir_len, DLG_MAX_INPUT_BYTES, &s_dir)) goto out;
        if (!dlg_copy_opt_utf8(default_name, default_name_len, DLG_MAX_INPUT_BYTES, &s_name)) goto out;
        if (s_name && !dlg_valid_default_name(s_name)) goto out;
        if (!dlg_parse_extensions(exts_nl, exts_nl_len, &exts)) goto out;

        uint64_t seq = 0uLL;
        pthread_mutex_lock(&g_mac_dlg_mu);
        if (mac_dlg_find_locked(host) != NULL) {
            pthread_mutex_unlock(&g_mac_dlg_mu);
            rc = DLG_ERR_BUSY;
            goto out;
        }
        MacActiveDialog *slot = NULL;
        for (uint32_t i = 0u; i < DLG_ACTIVE_SLOTS; i++) {
            if (!g_mac_active[i].used) { slot = &g_mac_active[i]; break; }
        }
        if (!slot) {
            pthread_mutex_unlock(&g_mac_dlg_mu);
            rc = DLG_ERR_BUSY;
            goto out;
        }
        seq = ++g_mac_dlg_seq;
        slot->used = true;
        slot->host = host;
        slot->seq = seq;
        slot->state = MAC_DLG_PENDING;
        slot->status = DLG_PENDING;
        slot->result_bytes = NULL;
        slot->result_len = 0u;
        g_mac_panels[slot - g_mac_active] = nil;
        pthread_mutex_unlock(&g_mac_dlg_mu);

        NSString *ns_title = s_title ? [NSString stringWithUTF8String:s_title] : nil;
        NSString *ns_prompt = s_prompt ? [NSString stringWithUTF8String:s_prompt] : nil;
        NSString *ns_dir = s_dir ? [NSString stringWithUTF8String:s_dir] : nil;
        NSString *ns_name = s_name ? [NSString stringWithUTF8String:s_name] : nil;
        NSArray<NSString *> *ext_copy = exts ? [exts copy] : nil;

        __block bool launched = false;
        mac_run_on_main(^{
            @autoreleasepool {
                NSSavePanel *panel = is_save ? [NSSavePanel savePanel] : [NSOpenPanel openPanel];
                if (!panel) return;
                if (ns_title.length > 0) panel.title = ns_title;
                if (ns_prompt.length > 0) panel.prompt = ns_prompt;
                if (ns_dir.length > 0) panel.directoryURL = [NSURL fileURLWithPath:ns_dir isDirectory:YES];
                if (is_save && ns_name.length > 0) panel.nameFieldStringValue = ns_name;
                if (!is_save) {
                    NSOpenPanel *op = (NSOpenPanel *)panel;
                    op.canChooseFiles = (flags & DLG_OPEN_FILES) != 0u;
                    op.canChooseDirectories = (flags & DLG_OPEN_DIRS) != 0u;
                    op.allowsMultipleSelection = (flags & DLG_OPEN_MULTI) != 0u;
                }
                if (ext_copy.count > 0) {
                    NSMutableArray<UTType *> *types = [NSMutableArray array];
                    for (NSString *ext in ext_copy) {
                        UTType *t = [UTType typeWithFilenameExtension:ext];
                        if (t) [types addObject:t];
                    }
                    if (types.count > 0) panel.allowedContentTypes = types;
                }

                pthread_mutex_lock(&g_mac_dlg_mu);
                MacActiveDialog *cur = mac_dlg_find_locked(host);
                if (!cur || cur->seq != seq || cur->state != MAC_DLG_PENDING) {
                    pthread_mutex_unlock(&g_mac_dlg_mu);
                    return;
                }
                g_mac_panels[cur - g_mac_active] = panel;
                pthread_mutex_unlock(&g_mac_dlg_mu);

                NSWindow *win = host != 0uLL ? (__bridge NSWindow *)blood_mac_nswindow(host) : nil;
                void (^handler)(NSModalResponse) = ^(NSModalResponse resp) {
                    NSArray<NSURL *> *picked = nil;
                    if (resp == NSModalResponseOK) {
                        if (is_save) {
                            picked = panel.URL ? @[panel.URL] : nil;
                        } else {
                            picked = ((NSOpenPanel *)panel).URLs;
                        }
                    }
                    mac_finish_panel(host, seq, resp, picked);
                };
                if (win) {
                    [panel beginSheetModalForWindow:win completionHandler:handler];
                } else {
                    [panel beginWithCompletionHandler:handler];
                }
                launched = true;
            }
        });

        if (!launched) {
            pthread_mutex_lock(&g_mac_dlg_mu);
            MacActiveDialog *cur = mac_dlg_find_locked(host);
            if (cur && cur->seq == seq) {
                cur->used = false;
                g_mac_panels[cur - g_mac_active] = nil;
                cur->state = MAC_DLG_IDLE;
            }
            pthread_mutex_unlock(&g_mac_dlg_mu);
            rc = DLG_ERR_FAILED;
            goto out;
        }
        rc = DLG_PENDING;
    }

out:
    free(s_name);
    free(s_dir);
    free(s_prompt);
    free(s_title);
    return rc;
}

int32_t blood_ui_dialog_open(
    uint64_t host,
    const uint8_t *title, uint64_t title_len,
    const uint8_t *prompt, uint64_t prompt_len,
    const uint8_t *dir, uint64_t dir_len,
    const uint8_t *exts_nl, uint64_t exts_nl_len,
    uint32_t flags
) {
    return mac_start_dialog(host, false, title, title_len, prompt, prompt_len, dir, dir_len, NULL, 0uLL, exts_nl, exts_nl_len, flags);
}

int32_t blood_ui_dialog_save(
    uint64_t host,
    const uint8_t *title, uint64_t title_len,
    const uint8_t *prompt, uint64_t prompt_len,
    const uint8_t *dir, uint64_t dir_len,
    const uint8_t *default_name, uint64_t default_name_len,
    const uint8_t *exts_nl, uint64_t exts_nl_len
) {
    return mac_start_dialog(host, true, title, title_len, prompt, prompt_len, dir, dir_len, default_name, default_name_len, exts_nl, exts_nl_len, 0u);
}

int32_t blood_ui_dialog_poll(uint64_t host, uint64_t *out_token, uint64_t *out_len) {
    if (!out_token || !out_len || out_token == out_len) return DLG_ERR_INVALID_ARG;
    *out_token = 0uLL;
    *out_len = 0uLL;
    if (host != 0uLL && !ui_mac_shell_alive(host)) {
        mac_dlg_on_shell_close(host);
        return DLG_ERR_CLOSED;
    }
    pthread_mutex_lock(&g_mac_dlg_mu);
    MacActiveDialog *d = mac_dlg_find_locked(host);
    if (!d) {
        pthread_mutex_unlock(&g_mac_dlg_mu);
        return DLG_ERR_INVALID_ARG;
    }
    if (d->state == MAC_DLG_PENDING) {
        pthread_mutex_unlock(&g_mac_dlg_mu);
        return DLG_PENDING;
    }
    int32_t st = d->status;
    uint8_t *bytes = d->result_bytes;
    size_t len = d->result_len;
    d->result_bytes = NULL;
    d->result_len = 0u;
    g_mac_panels[d - g_mac_active] = nil;
    d->used = false;
    d->state = MAC_DLG_IDLE;
    pthread_mutex_unlock(&g_mac_dlg_mu);

    if (st == DLG_OK) {
        if (!mac_result_store(bytes, len, out_token, out_len)) return DLG_ERR_FAILED;
    } else {
        free(bytes);
    }
    return st;
}

int32_t blood_ui_dialog_cancel(uint64_t host) {
    NSSavePanel *panel = nil;
    pthread_mutex_lock(&g_mac_dlg_mu);
    MacActiveDialog *d = mac_dlg_find_locked(host);
    if (!d) {
        pthread_mutex_unlock(&g_mac_dlg_mu);
        return DLG_ERR_INVALID_ARG;
    }
    panel = g_mac_panels[d - g_mac_active];
    g_mac_panels[d - g_mac_active] = nil;
    free(d->result_bytes);
    d->result_bytes = NULL;
    d->result_len = 0u;
    d->used = false;
    d->state = MAC_DLG_IDLE;
    pthread_mutex_unlock(&g_mac_dlg_mu);
    if (panel) {
        mac_run_on_main(^{
            @autoreleasepool {
                [panel cancel:nil];
            }
        });
    }
    return DLG_OK;
}

uint64_t blood_ui_dialog_result_copy(uint64_t token, uint8_t *out, uint64_t out_cap) {
    if (token == 0uLL || !out || out_cap == 0uLL) return 0uLL;
    uint32_t idx = (uint32_t)(token & 0xFFFFFFFFuLL);
    uint32_t gen = (uint32_t)(token >> 32);
    if (idx == 0u || idx > DLG_RESULT_SLOTS) return 0uLL;
    pthread_mutex_lock(&g_mac_dlg_mu);
    MacResultSlot *slot = &g_mac_results[idx - 1u];
    uint64_t copied = 0uLL;
    if (slot->used && slot->gen == gen && slot->bytes && slot->len <= out_cap) {
        memcpy(out, slot->bytes, slot->len);
        copied = (uint64_t)slot->len;
    }
    pthread_mutex_unlock(&g_mac_dlg_mu);
    return copied;
}

void blood_ui_dialog_result_free(uint64_t token) {
    if (token == 0uLL) return;
    uint32_t idx = (uint32_t)(token & 0xFFFFFFFFuLL);
    uint32_t gen = (uint32_t)(token >> 32);
    if (idx == 0u || idx > DLG_RESULT_SLOTS) return;
    pthread_mutex_lock(&g_mac_dlg_mu);
    MacResultSlot *slot = &g_mac_results[idx - 1u];
    if (slot->used && slot->gen == gen) {
        free(slot->bytes);
        slot->bytes = NULL;
        slot->len = 0u;
        slot->used = false;
    }
    pthread_mutex_unlock(&g_mac_dlg_mu);
}

int32_t blood_ui_open_url(uint64_t host, const uint8_t *url, uint64_t url_len) {
    if (!dlg_validate_http_url(url, url_len)) return DLG_ERR_INVALID_URL;
    if (host != 0uLL && !ui_mac_shell_alive(host)) return DLG_ERR_CLOSED;
    char *s_url = NULL;
    if (!dlg_copy_opt_utf8(url, url_len, DLG_MAX_URL_BYTES, &s_url) || !s_url) return DLG_ERR_INVALID_URL;
    __block bool ok = false;
    @autoreleasepool {
        NSString *str = [NSString stringWithUTF8String:s_url];
        NSURL *u = str ? [NSURL URLWithString:str] : nil;
        if (u) {
            mac_run_on_main(^{
                @autoreleasepool {
                    ok = [[NSWorkspace sharedWorkspace] openURL:u] == YES;
                }
            });
        }
    }
    free(s_url);
    return ok ? DLG_OK : DLG_ERR_FAILED;
}

int32_t blood_ui_reveal_file(uint64_t host, const uint8_t *path, uint64_t path_len) {
    if (!dlg_validate_reveal_path(path, path_len)) return DLG_ERR_INVALID_ARG;
    if (host != 0uLL && !ui_mac_shell_alive(host)) return DLG_ERR_CLOSED;
    char *s_path = NULL;
    if (!dlg_copy_opt_utf8(path, path_len, DLG_MAX_INPUT_BYTES, &s_path) || !s_path) return DLG_ERR_INVALID_ARG;
    struct stat st;
    if (lstat(s_path, &st) != 0 || !S_ISREG(st.st_mode)) {
        free(s_path);
        return DLG_ERR_INVALID_ARG;
    }
    __block bool ok = false;
    @autoreleasepool {
        NSString *str = [NSString stringWithUTF8String:s_path];
        NSURL *u = str ? [NSURL fileURLWithPath:str isDirectory:NO] : nil;
        if (u) {
            mac_run_on_main(^{
                @autoreleasepool {
                    [[NSWorkspace sharedWorkspace] activateFileViewerSelectingURLs:@[u]];
                    ok = true;
                }
            });
        }
    }
    free(s_path);
    return ok ? DLG_OK : DLG_ERR_FAILED;
}

int32_t blood_ui_notify(
    const uint8_t *title, uint64_t title_len,
    const uint8_t *body, uint64_t body_len,
    uint32_t has_subtitle, const uint8_t *subtitle, uint64_t subtitle_len,
    uint32_t has_identifier, const uint8_t *identifier, uint64_t identifier_len
) {
    (void)title; (void)title_len; (void)body; (void)body_len;
    (void)has_subtitle; (void)subtitle; (void)subtitle_len;
    (void)has_identifier; (void)identifier; (void)identifier_len;
    errno = ENOSYS;
    return DLG_ERR_UNSUPPORTED;
}

static const uint64_t MAC_CLIP_MIME_MAX       = 25uLL * 1024uLL * 1024uLL;
static const uint64_t MAC_CLIP_PEND_TTL_NS    = 1000000000uLL;
static const uint32_t MAC_CLIP_MAX_DIM        = 16384u;
static const uint64_t MAC_CLIP_MAX_PIXELS     = 67108864uLL; // 64M px / 256 MiB RGBA8

typedef struct MacClipPend {
    uint64_t  host;
    NSInteger change_count;
    char      mime[128];
    uint8_t  *bytes;
    size_t    len;
    uint64_t  ts_ns;
} MacClipPend;

static pthread_mutex_t g_mac_clip_mu = PTHREAD_MUTEX_INITIALIZER;
static MacClipPend     g_mac_clip_pend = { 0 };

static uint64_t mac_clip_now_ns(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000000uLL + (uint64_t)ts.tv_nsec;
}

static void mac_clip_clear_pend_locked(void) {
    free(g_mac_clip_pend.bytes);
    memset(&g_mac_clip_pend, 0, sizeof(g_mac_clip_pend));
}

static uint64_t mac_clip_copy(const void *src, uint64_t len, uint8_t *out, uint64_t cap) {
    if (!src || len == 0uLL || len > MAC_CLIP_MIME_MAX) return 0uLL;
    if (!out || cap == 0uLL) return len;
    if (len > cap) return 0uLL;
    memcpy(out, src, (size_t)len);
    if (len < cap) out[len] = 0u;
    return len;
}

static NSData *mac_clip_tiff_to_png_bounded(NSData *tiff) {
    if (!tiff || [tiff length] == 0u || (uint64_t)[tiff length] > MAC_CLIP_MIME_MAX) return nil;
    CGImageSourceRef src = CGImageSourceCreateWithData((__bridge CFDataRef)tiff, NULL);
    if (!src) return nil;
    NSData *png = nil;
    if (CGImageSourceGetCount(src) > 0) {
        CFDictionaryRef props = CGImageSourceCopyPropertiesAtIndex(src, 0, NULL);
        if (props) {
            CFNumberRef wn = (CFNumberRef)CFDictionaryGetValue(props, kCGImagePropertyPixelWidth);
            CFNumberRef hn = (CFNumberRef)CFDictionaryGetValue(props, kCGImagePropertyPixelHeight);
            int64_t w = 0, h = 0;
            bool ok_dims = wn && hn
                && CFNumberGetValue(wn, kCFNumberSInt64Type, &w)
                && CFNumberGetValue(hn, kCFNumberSInt64Type, &h)
                && w > 0 && h > 0
                && (uint64_t)w <= (uint64_t)MAC_CLIP_MAX_DIM
                && (uint64_t)h <= (uint64_t)MAC_CLIP_MAX_DIM
                && ((uint64_t)w * (uint64_t)h) <= MAC_CLIP_MAX_PIXELS;
            CFRelease(props);
            if (ok_dims) {
                NSBitmapImageRep *rep = [NSBitmapImageRep imageRepWithData:tiff];
                if (rep && [rep pixelsWide] > 0 && [rep pixelsHigh] > 0
                    && (uint64_t)[rep pixelsWide] <= (uint64_t)MAC_CLIP_MAX_DIM
                    && (uint64_t)[rep pixelsHigh] <= (uint64_t)MAC_CLIP_MAX_DIM
                    && ((uint64_t)[rep pixelsWide] * (uint64_t)[rep pixelsHigh]) <= MAC_CLIP_MAX_PIXELS) {
                    NSData *cand = [rep representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
                    if (cand && [cand length] > 0u && (uint64_t)[cand length] <= MAC_CLIP_MIME_MAX) {
                        png = cand;
                    }
                }
            }
        }
    }
    CFRelease(src);
    return png;
}

static bool mac_clip_has_window(uint64_t host) {
    if (host == 0uLL || !ui_mac_shell_alive(host)) return false;
    @autoreleasepool {
        return blood_mac_nswindow(host) != NULL;
    }
}

uint64_t blood_ui_clipboard_types(uint64_t host, uint8_t *out, uint64_t cap) {
    if (!mac_clip_has_window(host)) return 0uLL;
    __block NSData *joined = nil;
    mac_run_on_main(^{
        @autoreleasepool {
            NSPasteboard *pb = [NSPasteboard generalPasteboard];
            NSMutableArray<NSString *> *types = [NSMutableArray array];
            if ([pb canReadObjectForClasses:@[[NSURL class]]
                    options:@{ NSPasteboardURLReadingFileURLsOnlyKey: @YES }]) {
                [types addObject:@"text/uri-list"];
            }
            if ([pb availableTypeFromArray:@[NSPasteboardTypePNG, NSPasteboardTypeTIFF]] != nil) [types addObject:@"image/png"];
            if ([pb availableTypeFromArray:@[@"public.jpeg"]] != nil) [types addObject:@"image/jpeg"];
            if ([pb availableTypeFromArray:@[@"org.webmproject.webp"]] != nil) [types addObject:@"image/webp"];
            if ([pb availableTypeFromArray:@[@"com.compuserve.gif"]] != nil) [types addObject:@"image/gif"];
            if ([pb availableTypeFromArray:@[NSPasteboardTypeRTF]] != nil) [types addObject:@"text/rtf"];
            if ([pb availableTypeFromArray:@[NSPasteboardTypeString]] != nil) [types addObject:@"text/plain;charset=utf-8"];
            if ([types count] > 0) {
                joined = [[types componentsJoinedByString:@"\n"] dataUsingEncoding:NSUTF8StringEncoding];
            }
        }
    });
    if (!joined) return 0uLL;
    return mac_clip_copy([joined bytes], (uint64_t)[joined length], out, cap);
}

uint64_t blood_ui_clipboard_read_mime(uint64_t host, const uint8_t *mime, uint64_t mime_len, uint8_t *out, uint64_t cap) {
    if (!mac_clip_has_window(host) || !mime || mime_len == 0uLL || mime_len >= 128uLL) return 0uLL;
    char mime_str[128];
    memcpy(mime_str, mime, (size_t)mime_len);
    mime_str[mime_len] = '\0';

    __block NSInteger cur_change = 0;
    mac_run_on_main(^{
        @autoreleasepool {
            cur_change = [[NSPasteboard generalPasteboard] changeCount];
        }
    });

    pthread_mutex_lock(&g_mac_clip_mu);
    if (out && cap > 0uLL && g_mac_clip_pend.bytes && g_mac_clip_pend.len > 0u
        && g_mac_clip_pend.host == host
        && g_mac_clip_pend.change_count == cur_change
        && strcmp(g_mac_clip_pend.mime, mime_str) == 0) {
        bool fresh = (mac_clip_now_ns() - g_mac_clip_pend.ts_ns) <= MAC_CLIP_PEND_TTL_NS;
        uint64_t ret = fresh ? mac_clip_copy(g_mac_clip_pend.bytes, (uint64_t)g_mac_clip_pend.len, out, cap) : 0uLL;
        mac_clip_clear_pend_locked();
        pthread_mutex_unlock(&g_mac_clip_mu);
        if (fresh) return ret;
    } else if (g_mac_clip_pend.bytes) {
        mac_clip_clear_pend_locked();
        pthread_mutex_unlock(&g_mac_clip_mu);
    } else {
        pthread_mutex_unlock(&g_mac_clip_mu);
    }

    const char *mime_cstr = mime_str;
    __block NSData *payload = nil;
    mac_run_on_main(^{
        @autoreleasepool {
            NSPasteboard *pb = [NSPasteboard generalPasteboard];
            cur_change = [pb changeCount];
            if (strcmp(mime_cstr, "text/uri-list") == 0) {
                NSArray<NSURL *> *urls = [pb readObjectsForClasses:@[[NSURL class]]
                    options:@{ NSPasteboardURLReadingFileURLsOnlyKey: @YES }];
                if (urls && [urls count] > 0) {
                    NSUInteger limit = [urls count] > 64u ? 64u : [urls count];
                    NSMutableArray<NSString *> *lines = [NSMutableArray arrayWithCapacity:limit];
                    for (NSUInteger i = 0; i < limit; i++) {
                        NSString *abs = [urls[i] absoluteString];
                        if (abs) [lines addObject:abs];
                    }
                    payload = [[lines componentsJoinedByString:@"\r\n"] dataUsingEncoding:NSUTF8StringEncoding];
                }
            } else if (strcmp(mime_cstr, "image/png") == 0 || strcmp(mime_cstr, "public.png") == 0) {
                payload = [pb dataForType:NSPasteboardTypePNG];
                if (!payload) {
                    payload = mac_clip_tiff_to_png_bounded([pb dataForType:NSPasteboardTypeTIFF]);
                }
            } else if (strcmp(mime_cstr, "image/jpeg") == 0 || strcmp(mime_cstr, "public.jpeg") == 0) {
                payload = [pb dataForType:@"public.jpeg"];
            } else if (strcmp(mime_cstr, "image/webp") == 0 || strcmp(mime_cstr, "org.webmproject.webp") == 0) {
                payload = [pb dataForType:@"org.webmproject.webp"];
            } else if (strcmp(mime_cstr, "image/gif") == 0 || strcmp(mime_cstr, "com.compuserve.gif") == 0) {
                payload = [pb dataForType:@"com.compuserve.gif"];
            } else if (strcmp(mime_cstr, "text/rtf") == 0 || strcmp(mime_cstr, "application/rtf") == 0) {
                payload = [pb dataForType:NSPasteboardTypeRTF];
            } else if (strcmp(mime_cstr, "text/plain;charset=utf-8") == 0 || strcmp(mime_cstr, "text/plain") == 0) {
                NSString *s = [pb stringForType:NSPasteboardTypeString];
                if (s) payload = [s dataUsingEncoding:NSUTF8StringEncoding];
            }
        }
    });
    if (!payload || [payload length] == 0u || (uint64_t)[payload length] > MAC_CLIP_MIME_MAX) return 0uLL;
    uint64_t plen = (uint64_t)[payload length];
    if (!out || cap == 0uLL) {
        uint8_t *copy = (uint8_t *)malloc((size_t)plen);
        if (copy) {
            memcpy(copy, [payload bytes], (size_t)plen);
            pthread_mutex_lock(&g_mac_clip_mu);
            mac_clip_clear_pend_locked();
            g_mac_clip_pend.host = host;
            g_mac_clip_pend.change_count = cur_change;
            memcpy(g_mac_clip_pend.mime, mime_str, (size_t)mime_len + 1u);
            g_mac_clip_pend.bytes = copy;
            g_mac_clip_pend.len = (size_t)plen;
            g_mac_clip_pend.ts_ns = mac_clip_now_ns();
            pthread_mutex_unlock(&g_mac_clip_mu);
        }
        return plen;
    }
    return mac_clip_copy([payload bytes], plen, out, cap);
}
