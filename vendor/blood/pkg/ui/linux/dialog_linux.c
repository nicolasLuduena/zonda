// Linux desktop portal integration for pkg/ui (pkg/ui/linux/dialog_linux.c):
// - Non-blocking org.freedesktop.portal.FileChooser (OpenFile, SaveFile) via sd-bus (libsystemd),
//   with optional Wayland xdg-foreign-unstable-v2 or X11 parent window handles.
// - org.freedesktop.portal.OpenURI (OpenURI for strict http/https links, OpenDirectory with
//   O_NOFOLLOW regular-file fd for revealing existing files in their folder).
// - Notification stub (returns BLOOD_LINUX_DIALOG_ERR_UNSUPPORTED: Zonda's Rust UI does not use
//   desktop notifications).
//
// When <systemd/sd-bus.h> is absent (or -DUI_LINUX_HAS_PORTAL=0), compiles fail-closed stubs
// returning BLOOD_LINUX_DIALOG_ERR_UNSUPPORTED with errno = ENOSYS.
#ifndef _GNU_SOURCE
#define _GNU_SOURCE
#endif
#include "ui_linux.h"
#include <errno.h>
#include <stddef.h>
#include <stdint.h>

#if UI_LINUX_HAS_PORTAL
UI_LINUX_DEP_LIB("systemd");
#include <fcntl.h>
#include <limits.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <systemd/sd-bus.h>
#include <unistd.h>

#if UI_LINUX_HAS_SHELL && UI_LINUX_HAS_WAYLAND_PROTO
UI_LINUX_DEP_LIB("wayland-client");
#include <wayland-client.h>
#define UI_LINUX_HAS_XDG_FOREIGN 1
#else
#define UI_LINUX_HAS_XDG_FOREIGN 0
#endif

#define PORTAL_BUS_NAME        "org.freedesktop.portal.Desktop"
#define PORTAL_OBJECT_PATH     "/org/freedesktop/portal/desktop"
#define PORTAL_IFACE_CHOOSER   "org.freedesktop.portal.FileChooser"
#define PORTAL_IFACE_OPEN_URI  "org.freedesktop.portal.OpenURI"
#define PORTAL_IFACE_REQUEST   "org.freedesktop.portal.Request"
#define PORTAL_REQUEST_PREFIX  "/org/freedesktop/portal/desktop/request/"
#define PORTAL_OPEN_URI_USEC   ((uint64_t)2000000uLL)
#define DIALOG_MAX_EXTS        64u
#define DIALOG_RESULT_SLOTS    64u
#define DIALOG_ACTIVE_SLOTS    (UI_MAX_WINDOWS + 1u)

// ---- Strict UTF-8, extension, URL, path, and file:// URI validation ----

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
            if (b0 == 0xEDu && b1 >= 0xA0u) return false; // UTF-16 surrogates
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
    if (memchr(ptr, 0, n) != NULL) return false;
    if (!dlg_valid_utf8(ptr, n)) return false;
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

typedef struct {
    char  *items[DIALOG_MAX_EXTS];
    size_t count;
} DlgExtList;

static void dlg_ext_list_free(DlgExtList *list) {
    for (size_t i = 0u; i < list->count; i++) {
        free(list->items[i]);
        list->items[i] = NULL;
    }
    list->count = 0u;
}

static bool dlg_parse_extensions(const uint8_t *ptr, uint64_t len, DlgExtList *out) {
    memset(out, 0, sizeof(*out));
    if (len == 0uLL) return true;
    if (!ptr || len > BLOOD_LINUX_DIALOG_MAX_INPUT_BYTES || len >= (uint64_t)SIZE_MAX) return false;
    size_t n = (size_t)len;
    if (memchr(ptr, 0, n) != NULL || !dlg_valid_utf8(ptr, n)) return false;
    size_t start = 0u;
    while (start <= n) {
        size_t end = start;
        while (end < n && ptr[end] != (uint8_t)'\n') end++;
        size_t seg = end - start;
        if (seg == 0u || seg > 64u || out->count >= DIALOG_MAX_EXTS) {
            dlg_ext_list_free(out);
            return false;
        }
        for (size_t i = start; i < end; i++) {
            uint8_t b = ptr[i];
            if (b <= 0x20u || b == 0x7Fu || b == (uint8_t)'.' || b == (uint8_t)'/' ||
                b == (uint8_t)'\\' || b == (uint8_t)'*' || b == (uint8_t)'?' ||
                b == (uint8_t)'[' || b == (uint8_t)']') {
                dlg_ext_list_free(out);
                return false;
            }
        }
        char *glob = (char *)malloc(seg + 3u);
        if (!glob) {
            dlg_ext_list_free(out);
            return false;
        }
        glob[0] = '*';
        glob[1] = '.';
        memcpy(glob + 2, ptr + start, seg);
        glob[seg + 2u] = '\0';
        out->items[out->count++] = glob;
        if (end == n) break;
        start = end + 1u;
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

static bool dlg_is_rfc3986_reg_name_char(uint8_t b) {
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
            // Embedded IPv4 tail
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
            if (i < end && p[i] == (uint8_t)':') return false;
        }
    }
    return seen_dc ? (groups <= 7u) : (groups == 8u);
}

// Strict http:// and https:// URL validator (no file://, mailto:, javascript:, controls, or
// malformed authority).
static bool dlg_validate_http_url(const uint8_t *ptr, uint64_t len) {
    if (!ptr || len == 0uLL || len > BLOOD_LINUX_DIALOG_MAX_URL_BYTES || len >= (uint64_t)SIZE_MAX) {
        return false;
    }
    size_t n = (size_t)len;
    if (!dlg_valid_utf8(ptr, n)) return false;
    for (size_t i = 0u; i < n; i++) {
        uint8_t b = ptr[i];
        if (b <= 0x20u || b == 0x7Fu || b == (uint8_t)'\\') return false;
        if (b == 0xC2u && i + 1u < n && ptr[i + 1u] >= 0x80u && ptr[i + 1u] <= 0x9Fu) return false;
    }
    size_t auth_start = 0u;
    if (dlg_ascii_iprefix(ptr, n, "https://", 8u)) {
        auth_start = 8u;
    } else if (dlg_ascii_iprefix(ptr, n, "http://", 7u)) {
        auth_start = 7u;
    } else {
        return false;
    }
    size_t auth_end = auth_start;
    while (auth_end < n && ptr[auth_end] != (uint8_t)'/' && ptr[auth_end] != (uint8_t)'?' &&
           ptr[auth_end] != (uint8_t)'#') {
        auth_end++;
    }
    if (auth_end == auth_start) return false;
    // Reject userinfo completely (`@` in authority), matching Zonda's URL validators.
    for (size_t i = auth_start; i < auth_end; i++) {
        if (ptr[i] == (uint8_t)'@') return false;
    }
    size_t host_start = auth_start;
    size_t host_end = host_start;
    if (ptr[host_start] == (uint8_t)'[') {
        size_t close = host_start + 1u;
        while (close < auth_end && ptr[close] != (uint8_t)']') close++;
        if (close >= auth_end || close == host_start + 1u) return false;
        if (!dlg_scan_ipv6(ptr, host_start + 1u, close)) return false;
        host_end = close + 1u;
    } else {
        size_t max_host = auth_end - host_start;
        uint8_t host_stack[256];
        uint8_t *host_dec = (max_host <= sizeof(host_stack)) ? host_stack : (uint8_t *)malloc(max_host);
        if (!host_dec) return false;
        size_t host_dec_len = 0u;
        size_t i = host_start;
        bool host_ok = true;
        while (i < auth_end && ptr[i] != (uint8_t)':') {
            uint8_t b = ptr[i];
            uint8_t dec = b;
            if (b == (uint8_t)'%') {
                if (!dlg_scan_pct(ptr, i, auth_end, &dec)) { host_ok = false; break; }
                if (dlg_is_forbidden_host_byte(dec)) { host_ok = false; break; }
                i += 3u;
            } else if (b >= 0x80u || dlg_is_rfc3986_reg_name_char(b)) {
                i++;
            } else {
                host_ok = false;
                break;
            }
            host_dec[host_dec_len++] = dec;
        }
        host_end = i;
        if (host_ok) {
            if (host_dec_len == 0u || !dlg_valid_utf8(host_dec, host_dec_len)) {
                host_ok = false;
            } else {
                for (size_t j = 0u; j < host_dec_len; j++) {
                    uint8_t db = host_dec[j];
                    if (db <= 0x20u || db == 0x7Fu) { host_ok = false; break; }
                    if (db == 0xC2u && j + 1u < host_dec_len &&
                        host_dec[j + 1u] >= 0x80u && host_dec[j + 1u] <= 0x9Fu) {
                        host_ok = false;
                        break;
                    }
                }
            }
        }
        if (host_dec != host_stack) free(host_dec);
        if (!host_ok) return false;
    }
    if (host_end == host_start) return false;
    if (host_end < auth_end) {
        if (ptr[host_end] != (uint8_t)':') return false;
        if (host_end + 1u == auth_end) return false;
        uint32_t port = 0u;
        for (size_t i = host_end + 1u; i < auth_end; i++) {
            uint8_t b = ptr[i];
            if (b < (uint8_t)'0' || b > (uint8_t)'9') return false;
            if (port > 6553u || (port == 6553u && b > (uint8_t)'5')) return false;
            port = port * 10u + (uint32_t)(b - (uint8_t)'0');
        }
    }
    // Reject malformed %XX escapes and percent-encoded C0/DEL controls (%00..%1F, %7F)
    // in path/query/fragment.
    for (size_t i = auth_end; i < n; i++) {
        if (ptr[i] == (uint8_t)'%') {
            uint8_t dec = 0u;
            if (!dlg_scan_pct(ptr, i, n, &dec) || dec < 0x20u || dec == 0x7Fu) return false;
            i += 2u;
        }
    }
    return true;
}

// Rejects empty paths, embedded NUL, invalid UTF-8, relative paths, and any `..` segment
// (matching crates/zonda-doc/src/paths.rs validate_no_traversal + crates/zonda-ui/src/export.rs).
static bool dlg_validate_reveal_path(const uint8_t *ptr, uint64_t len) {
    if (!ptr || len == 0uLL || len > BLOOD_LINUX_DIALOG_MAX_INPUT_BYTES || len >= (uint64_t)SIZE_MAX) {
        return false;
    }
    size_t n = (size_t)len;
    if (ptr[0] != (uint8_t)'/') return false;
    if (memchr(ptr, 0, n) != NULL || !dlg_valid_utf8(ptr, n)) return false;
    size_t seg_start = 0u;
    for (size_t i = 0u; i <= n; i++) {
        if (i == n || ptr[i] == (uint8_t)'/' || ptr[i] == (uint8_t)'\\') {
            size_t seg_len = i - seg_start;
            if (seg_len == 2u && ptr[seg_start] == (uint8_t)'.' && ptr[seg_start + 1u] == (uint8_t)'.') {
                return false;
            }
            seg_start = i + 1u;
        }
    }
    return true;
}

// Decodes a strict local RFC 8089 `file://` URI into a newly allocated UTF-8 absolute path.
// Rejects non-file schemes, remote hosts, malformed/truncated %XX, %00, unencoded ?/#, and bad UTF-8.
static bool dlg_decode_file_uri(const char *uri, uint8_t **out_path, size_t *out_len) {
    *out_path = NULL;
    *out_len = 0u;
    if (!uri) return false;
    size_t n = strlen(uri);
    const uint8_t *p = (const uint8_t *)uri;
    if (!dlg_ascii_iprefix(p, n, "file://", 7u)) return false;
    size_t pos = 7u;
    if (pos < n && p[pos] != (uint8_t)'/') {
        if (dlg_ascii_iprefix(p + pos, n - pos, "localhost/", 10u)) {
            pos += 9u;
        } else {
            return false;
        }
    }
    if (pos >= n || p[pos] != (uint8_t)'/') return false;
    size_t rem = n - pos;
    if (rem > (size_t)BLOOD_LINUX_DIALOG_MAX_INPUT_BYTES * 3u) return false;
    uint8_t *buf = (uint8_t *)malloc(rem + 1u);
    if (!buf) return false;
    size_t w = 0u;
    for (size_t i = pos; i < n; ) {
        uint8_t b = p[i];
        if (b == 0u || b == (uint8_t)'?' || b == (uint8_t)'#') {
            free(buf);
            return false;
        }
        if (b == (uint8_t)'%') {
            uint8_t dec = 0u;
            if (!dlg_scan_pct(p, i, n, &dec) || dec == 0u) {
                free(buf);
                return false;
            }
            buf[w++] = dec;
            i += 3u;
        } else {
            buf[w++] = b;
            i += 1u;
        }
        if ((uint64_t)w > BLOOD_LINUX_DIALOG_MAX_INPUT_BYTES) {
            free(buf);
            return false;
        }
    }
    if (w == 0u || buf[0] != (uint8_t)'/' || !dlg_valid_utf8(buf, w)) {
        free(buf);
        return false;
    }
    buf[w] = 0u;
    *out_path = buf;
    *out_len = w;
    return true;
}

// ---- Wayland xdg-foreign-unstable-v2 parent window export ----

typedef struct {
#if UI_LINUX_HAS_XDG_FOREIGN
    struct wl_display     *dpy;
    struct wl_event_queue *queue;
    void                  *dpy_wrap;
    struct wl_registry    *reg;
    struct wl_proxy       *exporter;
    struct wl_proxy       *exported;
#endif
    char handle[256];
} WlForeignParent;

#if UI_LINUX_HAS_XDG_FOREIGN
static const struct wl_interface *xdg_exported_v2_ev_types[1] = { NULL };
static const struct wl_message xdg_exported_v2_reqs[1] = {
    { "destroy", "", xdg_exported_v2_ev_types },
};
static const struct wl_message xdg_exported_v2_evs[1] = {
    { "handle", "s", xdg_exported_v2_ev_types },
};
static const struct wl_interface zxdg_exported_v2_iface = {
    "zxdg_exported_v2", 1, 1, xdg_exported_v2_reqs, 1, xdg_exported_v2_evs,
};
static const struct wl_interface *xdg_exporter_v2_export_types[2] = {
    &zxdg_exported_v2_iface,
    &wl_surface_interface,
};
static const struct wl_message xdg_exporter_v2_reqs[2] = {
    { "destroy", "", xdg_exported_v2_ev_types },
    { "export_toplevel", "no", xdg_exporter_v2_export_types },
};
static const struct wl_interface zxdg_exporter_v2_iface = {
    "zxdg_exporter_v2", 1, 2, xdg_exporter_v2_reqs, 0, NULL,
};

typedef struct {
    struct wl_proxy *exporter;
    uint32_t         exporter_ver;
} WlForeignBindCtx;

static void wl_foreign_reg_global(
    void *data, struct wl_registry *reg, uint32_t name, const char *iface, uint32_t ver
) {
    WlForeignBindCtx *ctx = (WlForeignBindCtx *)data;
    if (!ctx->exporter && strcmp(iface, "zxdg_exporter_v2") == 0 && ver >= 1u) {
        ctx->exporter = (struct wl_proxy *)wl_registry_bind(reg, name, &zxdg_exporter_v2_iface, 1u);
        ctx->exporter_ver = 1u;
    }
}

static void wl_foreign_reg_remove(void *data, struct wl_registry *reg, uint32_t name) {
    (void)data; (void)reg; (void)name;
}

static const struct wl_registry_listener wl_foreign_reg_listener = {
    .global = wl_foreign_reg_global,
    .global_remove = wl_foreign_reg_remove,
};

typedef struct {
    void (*handle)(void *data, struct wl_proxy *exported, const char *handle);
} WlExportedListener;

static void wl_foreign_on_handle(void *data, struct wl_proxy *exported, const char *handle) {
    (void)exported;
    WlForeignParent *fp = (WlForeignParent *)data;
    if (handle && handle[0] && fp->handle[0] == '\0') {
        snprintf(fp->handle, sizeof(fp->handle), "wayland:%s", handle);
    }
}

static const WlExportedListener wl_foreign_exported_listener = {
    .handle = wl_foreign_on_handle,
};

static void wl_foreign_release(WlForeignParent *fp) {
    if (!fp) return;
    if (fp->exported) {
        wl_proxy_marshal_flags(fp->exported, 0u, NULL, 1u, WL_MARSHAL_FLAG_DESTROY);
        fp->exported = NULL;
    }
    if (fp->exporter) {
        wl_proxy_marshal_flags(fp->exporter, 0u, NULL, 1u, WL_MARSHAL_FLAG_DESTROY);
        fp->exporter = NULL;
    }
    if (fp->reg) {
        wl_registry_destroy(fp->reg);
        fp->reg = NULL;
    }
    if (fp->dpy_wrap) {
        wl_proxy_wrapper_destroy(fp->dpy_wrap);
        fp->dpy_wrap = NULL;
    }
    if (fp->dpy && wl_display_get_error(fp->dpy) == 0) {
        (void)wl_display_flush(fp->dpy);
    }
    if (fp->queue) {
        wl_event_queue_destroy(fp->queue);
        fp->queue = NULL;
    }
    fp->dpy = NULL;
    fp->handle[0] = '\0';
}

static void wl_foreign_export(WlForeignParent *fp, const UiLinuxSurfaceInfo *surf) {
    memset(fp, 0, sizeof(*fp));
    if (!surf || surf->kind != UI_SURFACE_WAYLAND || !surf->wl_display || !surf->wl_surface ||
        !surf->wl_has_toplevel) {
        return;
    }
    struct wl_display *dpy = (struct wl_display *)surf->wl_display;
    if (wl_display_get_error(dpy) != 0) return;
    struct wl_event_queue *q = wl_display_create_queue(dpy);
    if (!q) return;
    void *wrap = wl_proxy_create_wrapper(dpy);
    if (!wrap) {
        wl_event_queue_destroy(q);
        return;
    }
    wl_proxy_set_queue((struct wl_proxy *)wrap, q);
    struct wl_registry *reg = wl_display_get_registry((struct wl_display *)wrap);
    if (!reg) {
        wl_proxy_wrapper_destroy(wrap);
        wl_event_queue_destroy(q);
        return;
    }
    fp->dpy = dpy;
    fp->queue = q;
    fp->dpy_wrap = wrap;
    fp->reg = reg;

    WlForeignBindCtx ctx = { 0 };
    wl_registry_add_listener(reg, &wl_foreign_reg_listener, &ctx);
    int rt = wl_display_roundtrip_queue(dpy, q);
    fp->exporter = ctx.exporter;
    if (rt < 0 || !fp->exporter) {
        wl_foreign_release(fp);
        return;
    }
    struct wl_proxy *exported = wl_proxy_marshal_flags(
        fp->exporter, 1u, &zxdg_exported_v2_iface, 1u, 0u, NULL, surf->wl_surface
    );
    if (!exported) {
        wl_foreign_release(fp);
        return;
    }
    fp->exported = exported;
    wl_proxy_add_listener(
        exported,
        (void (**)(void))(uintptr_t)&wl_foreign_exported_listener,
        fp
    );
    if (wl_display_roundtrip_queue(dpy, q) < 0 || fp->handle[0] == '\0') {
        wl_foreign_release(fp);
    }
}
#else
static void wl_foreign_release(WlForeignParent *fp) {
    if (fp) fp->handle[0] = '\0';
}
static void wl_foreign_export(WlForeignParent *fp, const UiLinuxSurfaceInfo *surf) {
    (void)surf;
    if (fp) fp->handle[0] = '\0';
}
#endif

static void format_parent_window(
    const UiLinuxSurfaceInfo *surf, bool has_surf, WlForeignParent *wl_fp, char *out, size_t cap
) {
    out[0] = '\0';
    wl_foreign_release(wl_fp);
    if (!has_surf || !surf) return;
    if (surf->kind == UI_SURFACE_XCB && surf->xcb_window != 0u) {
        snprintf(out, cap, "x11:%x", (unsigned)surf->xcb_window);
    } else if (surf->kind == UI_SURFACE_WAYLAND) {
        wl_foreign_export(wl_fp, surf);
        if (wl_fp->handle[0] != '\0') {
            snprintf(out, cap, "%s", wl_fp->handle);
        }
    }
}

// ---- Generation-tagged result token table ----

typedef struct {
    uint32_t gen;
    bool     occupied;
    uint8_t *data;
    size_t   len;
} ResultSlot;

static pthread_mutex_t g_res_mu = PTHREAD_MUTEX_INITIALIZER;
static ResultSlot      g_res_slots[DIALOG_RESULT_SLOTS];

static bool result_slot_store_owned(
    uint8_t *data, size_t len, uint64_t *out_token, uint64_t *out_len
) {
    *out_token = 0uLL;
    *out_len = 0uLL;
    if (len == 0u) {
        free(data);
        return true;
    }
    if (!data || (uint64_t)len > BLOOD_LINUX_DIALOG_MAX_RESULT_BYTES) {
        free(data);
        return false;
    }
    bool stored = false;
    uint64_t tok = 0uLL;
    pthread_mutex_lock(&g_res_mu);
    for (uint32_t i = 0u; i < DIALOG_RESULT_SLOTS; i++) {
        if (!g_res_slots[i].occupied) {
            if (g_res_slots[i].gen == 0u) g_res_slots[i].gen = 1u;
            uint32_t gen = g_res_slots[i].gen;
            g_res_slots[i].occupied = true;
            g_res_slots[i].data = data;
            g_res_slots[i].len = len;
            tok = ((uint64_t)gen << 32u) | (uint64_t)(i + 1u);
            stored = true;
            break;
        }
    }
    pthread_mutex_unlock(&g_res_mu);
    if (!stored) {
        free(data);
        return false;
    }
    *out_token = tok;
    *out_len = (uint64_t)len;
    return true;
}

uint64_t blood_linux_dialog_result_copy(uint64_t token, uint8_t *out, uint64_t out_cap) {
    if (token == 0uLL || !out || out_cap == 0uLL) return 0uLL;
    uint32_t low = (uint32_t)(token & 0xFFFFFFFFuLL);
    uint32_t gen = (uint32_t)(token >> 32u);
    if (gen == 0u || low == 0u || low > DIALOG_RESULT_SLOTS) return 0uLL;
    uint32_t idx = low - 1u;
    uint64_t written = 0uLL;
    pthread_mutex_lock(&g_res_mu);
    const ResultSlot *slot = &g_res_slots[idx];
    if (slot->occupied && slot->gen == gen && slot->data && (uint64_t)slot->len <= out_cap) {
        memcpy(out, slot->data, slot->len);
        written = (uint64_t)slot->len;
    }
    pthread_mutex_unlock(&g_res_mu);
    return written;
}

void blood_linux_dialog_result_free(uint64_t token) {
    if (token == 0uLL) return;
    uint32_t low = (uint32_t)(token & 0xFFFFFFFFuLL);
    uint32_t gen = (uint32_t)(token >> 32u);
    if (gen == 0u || low == 0u || low > DIALOG_RESULT_SLOTS) return;
    uint32_t idx = low - 1u;
    uint8_t *to_free = NULL;
    pthread_mutex_lock(&g_res_mu);
    ResultSlot *slot = &g_res_slots[idx];
    if (slot->occupied && slot->gen == gen) {
        to_free = slot->data;
        slot->occupied = false;
        slot->data = NULL;
        slot->len = 0u;
        slot->gen += 1u;
        if (slot->gen == 0u) slot->gen = 1u;
    }
    pthread_mutex_unlock(&g_res_mu);
    free(to_free);
}

// ---- D-Bus / Portal helpers ----

static int32_t map_dbus_error(const sd_bus_error *err, int r) {
    if (err && err->name) {
        if (sd_bus_error_has_name(err, SD_BUS_ERROR_SERVICE_UNKNOWN) ||
            sd_bus_error_has_name(err, SD_BUS_ERROR_NAME_HAS_NO_OWNER) ||
            sd_bus_error_has_name(err, SD_BUS_ERROR_UNKNOWN_OBJECT) ||
            sd_bus_error_has_name(err, SD_BUS_ERROR_UNKNOWN_INTERFACE) ||
            sd_bus_error_has_name(err, SD_BUS_ERROR_UNKNOWN_METHOD) ||
            sd_bus_error_has_name(err, SD_BUS_ERROR_NO_SERVER) ||
            strcmp(err->name, "org.freedesktop.DBus.Error.Spawn.ServiceNotFound") == 0) {
            return BLOOD_LINUX_DIALOG_ERR_NO_PORTAL;
        }
    }
    if (r == -ENOENT || r == -ECONNREFUSED || r == -EHOSTUNREACH || r == -ENXIO) {
        return BLOOD_LINUX_DIALOG_ERR_NO_PORTAL;
    }
    return BLOOD_LINUX_DIALOG_ERR_FAILED;
}

static bool format_request_path(const char *unique_name, const char *token, char *out, size_t cap) {
    if (!unique_name || unique_name[0] != ':' || !token || !token[0]) return false;
    char sender[128];
    size_t w = 0u;
    for (const char *p = unique_name + 1; *p; p++) {
        if (w + 1u >= sizeof(sender)) return false;
        char c = *p;
        if (c == '.') c = '_';
        if (!((c >= '0' && c <= '9') || (c >= 'a' && c <= 'z') ||
              (c >= 'A' && c <= 'Z') || c == '_')) {
            return false;
        }
        sender[w++] = c;
    }
    if (w == 0u) return false;
    sender[w] = '\0';
    int n = snprintf(out, cap, "/org/freedesktop/portal/desktop/request/%s/%s", sender, token);
    return n > 0 && (size_t)n < cap;
}

static void next_handle_token(char *out, size_t cap) {
    static atomic_uint_fast64_t seq = 1uLL;
    uint64_t n = atomic_fetch_add_explicit(&seq, 1uLL, memory_order_relaxed);
    snprintf(out, cap, "zonda_%lu_%llu", (unsigned long)getpid(), (unsigned long long)n);
}

static int append_dict_string(sd_bus_message *m, const char *key, const char *val) {
    int r = sd_bus_message_open_container(m, 'e', "sv");
    if (r < 0) return r;
    r = sd_bus_message_append(m, "s", key);
    if (r < 0) return r;
    r = sd_bus_message_open_container(m, 'v', "s");
    if (r < 0) return r;
    r = sd_bus_message_append(m, "s", val);
    if (r < 0) return r;
    r = sd_bus_message_close_container(m);
    if (r < 0) return r;
    return sd_bus_message_close_container(m);
}

static int append_dict_bool(sd_bus_message *m, const char *key, int val) {
    int r = sd_bus_message_open_container(m, 'e', "sv");
    if (r < 0) return r;
    r = sd_bus_message_append(m, "s", key);
    if (r < 0) return r;
    r = sd_bus_message_open_container(m, 'v', "b");
    if (r < 0) return r;
    r = sd_bus_message_append(m, "b", val ? 1 : 0);
    if (r < 0) return r;
    r = sd_bus_message_close_container(m);
    if (r < 0) return r;
    return sd_bus_message_close_container(m);
}

// FileChooser current_folder expects a NUL-terminated byte array (`ay`).
static int append_dict_byte_path(sd_bus_message *m, const char *key, const char *path) {
    size_t len = strlen(path) + 1u;
    int r = sd_bus_message_open_container(m, 'e', "sv");
    if (r < 0) return r;
    r = sd_bus_message_append(m, "s", key);
    if (r < 0) return r;
    r = sd_bus_message_open_container(m, 'v', "ay");
    if (r < 0) return r;
    r = sd_bus_message_append_array(m, 'y', path, len);
    if (r < 0) return r;
    r = sd_bus_message_close_container(m);
    if (r < 0) return r;
    return sd_bus_message_close_container(m);
}

// Encodes allowed extensions as a single FileChooser filter: a(sa(us)).
static int append_dict_filters(sd_bus_message *m, const DlgExtList *exts) {
    if (!exts || exts->count == 0u) return 0;
    char label[256];
    size_t pos = 0u;
    for (size_t i = 0u; i < exts->count; i++) {
        const char *sep = (i > 0u) ? ", " : "";
        int n = snprintf(label + pos, sizeof(label) - pos, "%s%s", sep, exts->items[i]);
        if (n < 0 || (size_t)n >= sizeof(label) - pos) {
            if (sizeof(label) > 4u) memcpy(label + sizeof(label) - 4u, "...", 4u);
            break;
        }
        pos += (size_t)n;
    }
    int r = sd_bus_message_open_container(m, 'e', "sv");
    if (r < 0) return r;
    r = sd_bus_message_append(m, "s", "filters");
    if (r < 0) return r;
    r = sd_bus_message_open_container(m, 'v', "a(sa(us))");
    if (r < 0) return r;
    r = sd_bus_message_open_container(m, 'a', "(sa(us))");
    if (r < 0) return r;
    r = sd_bus_message_open_container(m, 'r', "sa(us)");
    if (r < 0) return r;
    r = sd_bus_message_append(m, "s", label);
    if (r < 0) return r;
    r = sd_bus_message_open_container(m, 'a', "(us)");
    if (r < 0) return r;
    for (size_t i = 0u; i < exts->count; i++) {
        r = sd_bus_message_append(m, "(us)", (uint32_t)0u, exts->items[i]);
        if (r < 0) return r;
    }
    r = sd_bus_message_close_container(m); // a(us)
    if (r < 0) return r;
    r = sd_bus_message_close_container(m); // (sa(us))
    if (r < 0) return r;
    r = sd_bus_message_close_container(m); // a(sa(us))
    if (r < 0) return r;
    r = sd_bus_message_close_container(m); // v
    if (r < 0) return r;
    return sd_bus_message_close_container(m); // e
}

// ---- Non-blocking active FileChooser dialog table ----

typedef enum {
    DLG_STATE_EMPTY = 0,
    DLG_STATE_PENDING = 1,
    DLG_STATE_DONE = 2,
} DialogState;

typedef struct {
    DialogState     state;
    uint64_t        host;
    bool            allow_multiple;
    bool            is_save;
    sd_bus         *bus;
    sd_bus_slot    *call_slot;
    sd_bus_slot    *sig_slot;
    sd_bus_slot    *alt_sig_slot;
    char            req_path[256];
    bool            has_req_path;
    WlForeignParent wl_parent;
    int32_t         result_status;
    uint8_t        *result_bytes;
    size_t          result_len;
} ActiveDialog;

static pthread_mutex_t g_dlg_mu = PTHREAD_MUTEX_INITIALIZER;
static ActiveDialog    g_dialogs[DIALOG_ACTIVE_SLOTS];
static pthread_once_t  g_hooks_once = PTHREAD_ONCE_INIT;

static void dialog_teardown_bus_locked(ActiveDialog *d, bool send_close) {
    if (send_close && d->bus && d->has_req_path && d->req_path[0] == '/') {
        sd_bus_message *close_msg = NULL;
        if (sd_bus_message_new_method_call(
                d->bus, &close_msg, PORTAL_BUS_NAME, d->req_path, PORTAL_IFACE_REQUEST, "Close"
            ) >= 0) {
            (void)sd_bus_send(d->bus, close_msg, NULL);
            (void)sd_bus_flush(d->bus);
            sd_bus_message_unref(close_msg);
        }
    }
    if (d->call_slot) { sd_bus_slot_unref(d->call_slot); d->call_slot = NULL; }
    if (d->sig_slot) { sd_bus_slot_unref(d->sig_slot); d->sig_slot = NULL; }
    if (d->alt_sig_slot) { sd_bus_slot_unref(d->alt_sig_slot); d->alt_sig_slot = NULL; }
    if (d->bus) { sd_bus_flush_close_unref(d->bus); d->bus = NULL; }
    wl_foreign_release(&d->wl_parent);
    d->has_req_path = false;
    d->req_path[0] = '\0';
}

static void dialog_clear_slot_locked(ActiveDialog *d, bool send_close) {
    dialog_teardown_bus_locked(d, send_close);
    free(d->result_bytes);
    d->result_bytes = NULL;
    d->result_len = 0u;
    d->state = DLG_STATE_EMPTY;
    d->host = 0uLL;
    d->result_status = BLOOD_LINUX_DIALOG_ERR_FAILED;
}

static ActiveDialog *dialog_find_locked(uint64_t host) {
    for (uint32_t i = 0u; i < DIALOG_ACTIVE_SLOTS; i++) {
        if (g_dialogs[i].state != DLG_STATE_EMPTY && g_dialogs[i].host == host) {
            return &g_dialogs[i];
        }
    }
    return NULL;
}

static void dialog_on_shell_close(uint64_t host) {
    if (host == 0uLL) return;
    pthread_mutex_lock(&g_dlg_mu);
    ActiveDialog *d = dialog_find_locked(host);
    if (d) {
        dialog_clear_slot_locked(d, true);
    }
    pthread_mutex_unlock(&g_dlg_mu);
}

static bool dialog_is_active_for_host(uint64_t host) {
    pthread_mutex_lock(&g_dlg_mu);
    ActiveDialog *d = dialog_find_locked(host);
    bool active = (d != NULL);
    pthread_mutex_unlock(&g_dlg_mu);
    return active;
}

static void dialog_register_hooks_once(void) {
    ui_linux_dialog_set_hooks(dialog_on_shell_close, dialog_is_active_for_host);
}

static void dialog_finish_locked(ActiveDialog *d, int32_t status, uint8_t *bytes, size_t len) {
    if (d->state != DLG_STATE_PENDING) {
        free(bytes);
        return;
    }
    free(d->result_bytes);
    d->result_bytes = bytes;
    d->result_len = len;
    d->result_status = status;
    d->state = DLG_STATE_DONE;
}

static int on_portal_response(sd_bus_message *m, void *userdata, sd_bus_error *ret_err) {
    (void)ret_err;
    ActiveDialog *d = (ActiveDialog *)userdata;
    if (!d || d->state != DLG_STATE_PENDING) return 0;

    uint32_t response = 2u;
    if (sd_bus_message_read(m, "u", &response) < 0) {
        dialog_finish_locked(d, BLOOD_LINUX_DIALOG_ERR_FAILED, NULL, 0u);
        return 0;
    }
    if (response == 1u) {
        dialog_finish_locked(d, BLOOD_LINUX_DIALOG_CANCELLED, NULL, 0u);
        return 0;
    }
    if (response != 0u) {
        dialog_finish_locked(d, BLOOD_LINUX_DIALOG_ERR_FAILED, NULL, 0u);
        return 0;
    }

    if (sd_bus_message_enter_container(m, 'a', "{sv}") < 0) {
        dialog_finish_locked(d, BLOOD_LINUX_DIALOG_ERR_FAILED, NULL, 0u);
        return 0;
    }

    bool found_uris = false;
    bool parse_ok = true;
    uint8_t *out_buf = NULL;
    size_t out_len = 0u;
    size_t out_cap = 0u;
    uint32_t uri_count = 0u;

    int r;
    while ((r = sd_bus_message_enter_container(m, 'e', "sv")) > 0) {
        const char *key = NULL;
        if (sd_bus_message_read(m, "s", &key) < 0 || !key) {
            parse_ok = false;
            break;
        }
        if (strcmp(key, "uris") == 0) {
            if (found_uris) {
                parse_ok = false;
                break;
            }
            found_uris = true;
            if (sd_bus_message_enter_container(m, 'v', "as") < 0 ||
                sd_bus_message_enter_container(m, 'a', "s") < 0) {
                parse_ok = false;
                break;
            }
            const char *uri = NULL;
            while ((r = sd_bus_message_read(m, "s", &uri)) > 0) {
                if (uri_count >= BLOOD_LINUX_DIALOG_MAX_URIS) {
                    parse_ok = false;
                    break;
                }
                if ((d->is_save || !d->allow_multiple) && uri_count >= 1u) {
                    parse_ok = false;
                    break;
                }
                uint8_t *path = NULL;
                size_t path_len = 0u;
                if (!dlg_decode_file_uri(uri, &path, &path_len)) {
                    parse_ok = false;
                    break;
                }
                size_t sep = (out_len > 0u) ? 1u : 0u;
                if ((uint64_t)path_len > BLOOD_LINUX_DIALOG_MAX_RESULT_BYTES ||
                    (uint64_t)sep > BLOOD_LINUX_DIALOG_MAX_RESULT_BYTES - (uint64_t)path_len ||
                    (uint64_t)out_len > BLOOD_LINUX_DIALOG_MAX_RESULT_BYTES - (uint64_t)path_len - (uint64_t)sep) {
                    free(path);
                    parse_ok = false;
                    break;
                }
                size_t need = out_len + sep + path_len;
                if (need > out_cap) {
                    size_t next_cap = out_cap ? out_cap : 256u;
                    while (next_cap < need) {
                        if (next_cap > SIZE_MAX / 2u) { next_cap = need; break; }
                        next_cap *= 2u;
                    }
                    uint8_t *grown = (uint8_t *)realloc(out_buf, next_cap);
                    if (!grown) {
                        free(path);
                        parse_ok = false;
                        break;
                    }
                    out_buf = grown;
                    out_cap = next_cap;
                }
                if (sep > 0u) out_buf[out_len++] = 0u;
                memcpy(out_buf + out_len, path, path_len);
                out_len += path_len;
                free(path);
                uri_count++;
            }
            if (r < 0) parse_ok = false;
            if (!parse_ok) break;
            if (sd_bus_message_exit_container(m) < 0 || sd_bus_message_exit_container(m) < 0) {
                parse_ok = false;
                break;
            }
        } else {
            if (sd_bus_message_skip(m, "v") < 0) {
                parse_ok = false;
                break;
            }
        }
        if (sd_bus_message_exit_container(m) < 0) {
            parse_ok = false;
            break;
        }
    }
    if (r < 0) parse_ok = false;
    if (parse_ok && sd_bus_message_exit_container(m) < 0) parse_ok = false;

    if (!parse_ok || !found_uris || uri_count == 0u || out_len == 0u) {
        free(out_buf);
        dialog_finish_locked(d, BLOOD_LINUX_DIALOG_ERR_FAILED, NULL, 0u);
        return 0;
    }
    dialog_finish_locked(d, BLOOD_LINUX_DIALOG_OK, out_buf, out_len);
    return 0;
}

static int on_portal_match_install(sd_bus_message *m, void *userdata, sd_bus_error *ret_err) {
    (void)ret_err;
    ActiveDialog *d = (ActiveDialog *)userdata;
    if (!d || d->state != DLG_STATE_PENDING) return 0;
    if (sd_bus_message_is_method_error(m, NULL)) {
        dialog_finish_locked(d, BLOOD_LINUX_DIALOG_ERR_FAILED, NULL, 0u);
    }
    return 0;
}

static int on_portal_call_reply(sd_bus_message *m, void *userdata, sd_bus_error *ret_err) {
    (void)ret_err;
    ActiveDialog *d = (ActiveDialog *)userdata;
    if (!d || d->state != DLG_STATE_PENDING) return 0;

    if (sd_bus_message_is_method_error(m, NULL)) {
        const sd_bus_error *err = sd_bus_message_get_error(m);
        int32_t st = map_dbus_error(err, -EIO);
        dialog_finish_locked(d, st, NULL, 0u);
        return 0;
    }

    const char *returned_path = NULL;
    if (sd_bus_message_read(m, "o", &returned_path) < 0 || !returned_path) {
        dialog_finish_locked(d, BLOOD_LINUX_DIALOG_ERR_FAILED, NULL, 0u);
        return 0;
    }
    size_t prefix_len = sizeof(PORTAL_REQUEST_PREFIX) - 1u;
    size_t path_len = strlen(returned_path);
    if (path_len <= prefix_len || path_len >= sizeof(d->req_path) ||
        memcmp(returned_path, PORTAL_REQUEST_PREFIX, prefix_len) != 0) {
        dialog_finish_locked(d, BLOOD_LINUX_DIALOG_ERR_FAILED, NULL, 0u);
        return 0;
    }
    if (strcmp(returned_path, d->req_path) != 0) {
        sd_bus_slot *new_slot = NULL;
        int mr = sd_bus_match_signal_async(
            d->bus, &new_slot, PORTAL_BUS_NAME, returned_path,
            PORTAL_IFACE_REQUEST, "Response", on_portal_response, on_portal_match_install, d
        );
        if (mr < 0) {
            dialog_finish_locked(d, BLOOD_LINUX_DIALOG_ERR_FAILED, NULL, 0u);
            return 0;
        }
        if (d->sig_slot) {
            sd_bus_slot_unref(d->sig_slot);
            d->sig_slot = NULL;
        }
        if (d->alt_sig_slot) {
            sd_bus_slot_unref(d->alt_sig_slot);
            d->alt_sig_slot = NULL;
        }
        d->alt_sig_slot = new_slot;
        snprintf(d->req_path, sizeof(d->req_path), "%s", returned_path);
    }
    return 0;
}

static int32_t start_file_dialog(
    uint64_t host,
    bool is_save,
    const uint8_t *title, uint64_t title_len,
    const uint8_t *prompt, uint64_t prompt_len,
    const uint8_t *dir, uint64_t dir_len,
    const uint8_t *default_name, uint64_t default_name_len,
    const uint8_t *exts_nl, uint64_t exts_nl_len,
    uint32_t flags
) {
    pthread_once(&g_hooks_once, dialog_register_hooks_once);

    if (!is_save) {
        if ((flags & ~(BLOOD_LINUX_DIALOG_OPEN_FILES | BLOOD_LINUX_DIALOG_OPEN_DIRS |
                       BLOOD_LINUX_DIALOG_OPEN_MULTI)) != 0u) {
            return BLOOD_LINUX_DIALOG_ERR_INVALID_ARG;
        }
        bool want_files = (flags & BLOOD_LINUX_DIALOG_OPEN_FILES) != 0u;
        bool want_dirs = (flags & BLOOD_LINUX_DIALOG_OPEN_DIRS) != 0u;
        if (!want_files && !want_dirs) return BLOOD_LINUX_DIALOG_ERR_INVALID_ARG;
        if (want_files && want_dirs) return BLOOD_LINUX_DIALOG_ERR_UNSUPPORTED;
    }

    char *s_title = NULL;
    char *s_prompt = NULL;
    char *s_dir = NULL;
    char *s_name = NULL;
    DlgExtList exts = { 0 };
    int32_t rc = BLOOD_LINUX_DIALOG_ERR_INVALID_ARG;

    if (!dlg_copy_opt_utf8(title, title_len, BLOOD_LINUX_DIALOG_MAX_INPUT_BYTES, &s_title)) goto out_args;
    if (!dlg_copy_opt_utf8(prompt, prompt_len, BLOOD_LINUX_DIALOG_MAX_INPUT_BYTES, &s_prompt)) goto out_args;
    if (!dlg_copy_opt_utf8(dir, dir_len, BLOOD_LINUX_DIALOG_MAX_INPUT_BYTES, &s_dir)) goto out_args;
    if (is_save) {
        if (!dlg_copy_opt_utf8(default_name, default_name_len, BLOOD_LINUX_DIALOG_MAX_INPUT_BYTES, &s_name)) {
            goto out_args;
        }
        if (!dlg_valid_default_name(s_name)) goto out_args;
    }
    if (!dlg_parse_extensions(exts_nl, exts_nl_len, &exts)) goto out_args;

    UiLinuxSurfaceInfo surf = { 0 };
    bool has_surf = false;
    if (host != 0uLL) {
        if (!ui_linux_shell_surface_info(host, &surf)) {
            rc = BLOOD_LINUX_DIALOG_ERR_CLOSED;
            goto out_args;
        }
        has_surf = true;
    }

    pthread_mutex_lock(&g_dlg_mu);
    bool already_open = (dialog_find_locked(host) != NULL);
    pthread_mutex_unlock(&g_dlg_mu);
    if (already_open) {
        rc = BLOOD_LINUX_DIALOG_ERR_BUSY;
        goto out_args;
    }

    sd_bus *bus = NULL;
    int r = sd_bus_open_user(&bus);
    if (r < 0 || !bus) {
        rc = BLOOD_LINUX_DIALOG_ERR_NO_PORTAL;
        goto out_args;
    }

    const char *unique_name = NULL;
    if (sd_bus_get_unique_name(bus, &unique_name) < 0 || !unique_name) {
        sd_bus_flush_close_unref(bus);
        rc = BLOOD_LINUX_DIALOG_ERR_NO_PORTAL;
        goto out_args;
    }

    char token[64];
    next_handle_token(token, sizeof(token));
    char req_path[256];
    if (!format_request_path(unique_name, token, req_path, sizeof(req_path))) {
        sd_bus_flush_close_unref(bus);
        rc = BLOOD_LINUX_DIALOG_ERR_FAILED;
        goto out_args;
    }

    WlForeignParent wl_fp = { 0 };
    char parent_win[256];
    format_parent_window(&surf, has_surf, &wl_fp, parent_win, sizeof(parent_win));

    rc = BLOOD_LINUX_DIALOG_ERR_FAILED;
    sd_bus_message *msg = NULL;
    const char *method = is_save ? "SaveFile" : "OpenFile";
    r = sd_bus_message_new_method_call(
        bus, &msg, PORTAL_BUS_NAME, PORTAL_OBJECT_PATH, PORTAL_IFACE_CHOOSER, method
    );
    if (r < 0) goto out_bus;
    r = sd_bus_message_append(msg, "ss", parent_win, s_title ? s_title : "");
    if (r < 0) goto out_msg;
    r = sd_bus_message_open_container(msg, 'a', "{sv}");
    if (r < 0) goto out_msg;
    r = append_dict_string(msg, "handle_token", token);
    if (r < 0) goto out_msg;
    r = append_dict_bool(msg, "modal", 1);
    if (r < 0) goto out_msg;
    if (s_prompt && s_prompt[0]) {
        r = append_dict_string(msg, "accept_label", s_prompt);
        if (r < 0) goto out_msg;
    }
    if (s_dir && s_dir[0]) {
        r = append_dict_byte_path(msg, "current_folder", s_dir);
        if (r < 0) goto out_msg;
    }
    if (!is_save) {
        if ((flags & BLOOD_LINUX_DIALOG_OPEN_MULTI) != 0u) {
            r = append_dict_bool(msg, "multiple", 1);
            if (r < 0) goto out_msg;
        }
        if ((flags & BLOOD_LINUX_DIALOG_OPEN_DIRS) != 0u) {
            r = append_dict_bool(msg, "directory", 1);
            if (r < 0) goto out_msg;
        }
    } else if (s_name && s_name[0]) {
        r = append_dict_string(msg, "current_name", s_name);
        if (r < 0) goto out_msg;
    }
    if (exts.count > 0u) {
        r = append_dict_filters(msg, &exts);
        if (r < 0) goto out_msg;
    }
    r = sd_bus_message_close_container(msg);
    if (r < 0) goto out_msg;

    pthread_mutex_lock(&g_dlg_mu);
    if (dialog_find_locked(host) != NULL) {
        pthread_mutex_unlock(&g_dlg_mu);
        rc = BLOOD_LINUX_DIALOG_ERR_BUSY;
        goto out_msg;
    }
    ActiveDialog *slot = NULL;
    for (uint32_t i = 0u; i < DIALOG_ACTIVE_SLOTS; i++) {
        if (g_dialogs[i].state == DLG_STATE_EMPTY) {
            slot = &g_dialogs[i];
            break;
        }
    }
    if (!slot) {
        pthread_mutex_unlock(&g_dlg_mu);
        rc = BLOOD_LINUX_DIALOG_ERR_BUSY;
        goto out_msg;
    }
    memset(slot, 0, sizeof(*slot));
    slot->state = DLG_STATE_PENDING;
    slot->host = host;
    slot->is_save = is_save;
    slot->allow_multiple = (!is_save && (flags & BLOOD_LINUX_DIALOG_OPEN_MULTI) != 0u);
    slot->bus = bus;
    slot->wl_parent = wl_fp;
    memset(&wl_fp, 0, sizeof(wl_fp));
    snprintf(slot->req_path, sizeof(slot->req_path), "%s", req_path);
    slot->has_req_path = true;

    r = sd_bus_match_signal(
        bus, &slot->sig_slot, PORTAL_BUS_NAME, slot->req_path,
        PORTAL_IFACE_REQUEST, "Response", on_portal_response, slot
    );
    if (r >= 0) {
        r = sd_bus_call_async(bus, &slot->call_slot, msg, on_portal_call_reply, slot, 0uLL);
    }
    if (r >= 0) {
        (void)sd_bus_flush(bus);
    }
    if (r < 0) {
        dialog_clear_slot_locked(slot, false);
        pthread_mutex_unlock(&g_dlg_mu);
        sd_bus_message_unref(msg);
        rc = map_dbus_error(NULL, r);
        goto out_args;
    }
    pthread_mutex_unlock(&g_dlg_mu);
    sd_bus_message_unref(msg);
    rc = BLOOD_LINUX_DIALOG_PENDING;
    goto out_args;

out_msg:
    sd_bus_message_unref(msg);
out_bus:
    wl_foreign_release(&wl_fp);
    sd_bus_flush_close_unref(bus);
out_args:
    dlg_ext_list_free(&exts);
    free(s_name);
    free(s_dir);
    free(s_prompt);
    free(s_title);
    return rc;
}

int32_t blood_linux_dialog_open(
    uint64_t host,
    const uint8_t *title, uint64_t title_len,
    const uint8_t *prompt, uint64_t prompt_len,
    const uint8_t *dir, uint64_t dir_len,
    const uint8_t *exts_nl, uint64_t exts_nl_len,
    uint32_t flags
) {
    return start_file_dialog(
        host, false, title, title_len, prompt, prompt_len, dir, dir_len, NULL, 0uLL,
        exts_nl, exts_nl_len, flags
    );
}

int32_t blood_linux_dialog_save(
    uint64_t host,
    const uint8_t *title, uint64_t title_len,
    const uint8_t *prompt, uint64_t prompt_len,
    const uint8_t *dir, uint64_t dir_len,
    const uint8_t *default_name, uint64_t default_name_len,
    const uint8_t *exts_nl, uint64_t exts_nl_len
) {
    return start_file_dialog(
        host, true, title, title_len, prompt, prompt_len, dir, dir_len,
        default_name, default_name_len, exts_nl, exts_nl_len, 0u
    );
}

int32_t blood_linux_dialog_poll(uint64_t host, uint64_t *out_token, uint64_t *out_len) {
    if (!out_token || !out_len || out_token == out_len) return BLOOD_LINUX_DIALOG_ERR_INVALID_ARG;
    *out_token = 0uLL;
    *out_len = 0uLL;

    if (host != 0uLL) {
        UiLinuxSurfaceInfo surf = { 0 };
        if (!ui_linux_shell_surface_info(host, &surf)) {
            dialog_on_shell_close(host);
            return BLOOD_LINUX_DIALOG_ERR_CLOSED;
        }
    }

    pthread_mutex_lock(&g_dlg_mu);
    ActiveDialog *d = dialog_find_locked(host);
    if (!d) {
        pthread_mutex_unlock(&g_dlg_mu);
        return BLOOD_LINUX_DIALOG_ERR_INVALID_ARG;
    }

    while (d->state == DLG_STATE_PENDING && d->bus) {
        int r = sd_bus_process(d->bus, NULL);
        if (r < 0) {
            dialog_finish_locked(d, BLOOD_LINUX_DIALOG_ERR_FAILED, NULL, 0u);
            break;
        }
        if (r == 0) {
            if (sd_bus_is_open(d->bus) <= 0) {
                dialog_finish_locked(d, BLOOD_LINUX_DIALOG_ERR_FAILED, NULL, 0u);
            }
            break;
        }
    }

    if (d->state == DLG_STATE_PENDING) {
        pthread_mutex_unlock(&g_dlg_mu);
        return BLOOD_LINUX_DIALOG_PENDING;
    }

    int32_t st = d->result_status;
    uint8_t *bytes = d->result_bytes;
    size_t len = d->result_len;
    d->result_bytes = NULL;
    d->result_len = 0u;
    dialog_clear_slot_locked(d, false);
    pthread_mutex_unlock(&g_dlg_mu);

    if (st == BLOOD_LINUX_DIALOG_OK) {
        if (!result_slot_store_owned(bytes, len, out_token, out_len)) {
            return BLOOD_LINUX_DIALOG_ERR_FAILED;
        }
    } else {
        free(bytes);
    }
    return st;
}

int32_t blood_linux_dialog_cancel(uint64_t host) {
    pthread_mutex_lock(&g_dlg_mu);
    ActiveDialog *d = dialog_find_locked(host);
    if (!d) {
        pthread_mutex_unlock(&g_dlg_mu);
        return BLOOD_LINUX_DIALOG_ERR_INVALID_ARG;
    }
    dialog_clear_slot_locked(d, true);
    pthread_mutex_unlock(&g_dlg_mu);
    return BLOOD_LINUX_DIALOG_OK;
}

// ---- OpenURI: open http/https link & reveal existing file in folder ----

int32_t blood_linux_open_url(uint64_t host, const uint8_t *url, uint64_t url_len) {
    if (!dlg_validate_http_url(url, url_len)) return BLOOD_LINUX_DIALOG_ERR_INVALID_URL;

    UiLinuxSurfaceInfo surf = { 0 };
    bool has_surf = false;
    if (host != 0uLL) {
        if (!ui_linux_shell_surface_info(host, &surf)) return BLOOD_LINUX_DIALOG_ERR_CLOSED;
        has_surf = true;
    }

    char *s_url = NULL;
    if (!dlg_copy_opt_utf8(url, url_len, BLOOD_LINUX_DIALOG_MAX_URL_BYTES, &s_url) || !s_url) {
        return BLOOD_LINUX_DIALOG_ERR_INVALID_URL;
    }

    sd_bus *bus = NULL;
    int r = sd_bus_open_user(&bus);
    if (r < 0 || !bus) {
        free(s_url);
        return BLOOD_LINUX_DIALOG_ERR_NO_PORTAL;
    }

    WlForeignParent wl_fp = { 0 };
    char parent_win[256];
    format_parent_window(&surf, has_surf, &wl_fp, parent_win, sizeof(parent_win));

    char token[64];
    next_handle_token(token, sizeof(token));

    sd_bus_message *msg = NULL;
    sd_bus_message *reply = NULL;
    sd_bus_error err = SD_BUS_ERROR_NULL;
    int32_t rc = BLOOD_LINUX_DIALOG_ERR_FAILED;

    r = sd_bus_message_new_method_call(
        bus, &msg, PORTAL_BUS_NAME, PORTAL_OBJECT_PATH, PORTAL_IFACE_OPEN_URI, "OpenURI"
    );
    if (r >= 0) r = sd_bus_message_append(msg, "ss", parent_win, s_url);
    if (r >= 0) r = sd_bus_message_open_container(msg, 'a', "{sv}");
    if (r >= 0) r = append_dict_string(msg, "handle_token", token);
    if (r >= 0) r = sd_bus_message_close_container(msg);
    if (r >= 0) {
        r = sd_bus_call(bus, msg, PORTAL_OPEN_URI_USEC, &err, &reply);
        if (r >= 0) {
            rc = BLOOD_LINUX_DIALOG_OK;
        } else {
            rc = map_dbus_error(&err, r);
        }
    }

    sd_bus_error_free(&err);
    sd_bus_message_unref(reply);
    sd_bus_message_unref(msg);
    wl_foreign_release(&wl_fp);
    sd_bus_flush_close_unref(bus);
    free(s_url);
    return rc;
}

int32_t blood_linux_reveal_file(uint64_t host, const uint8_t *path, uint64_t path_len) {
    if (!dlg_validate_reveal_path(path, path_len)) return BLOOD_LINUX_DIALOG_ERR_INVALID_ARG;

    UiLinuxSurfaceInfo surf = { 0 };
    bool has_surf = false;
    if (host != 0uLL) {
        if (!ui_linux_shell_surface_info(host, &surf)) return BLOOD_LINUX_DIALOG_ERR_CLOSED;
        has_surf = true;
    }

    char *s_path = NULL;
    if (!dlg_copy_opt_utf8(path, path_len, BLOOD_LINUX_DIALOG_MAX_INPUT_BYTES, &s_path) || !s_path) {
        return BLOOD_LINUX_DIALOG_ERR_INVALID_ARG;
    }

    // Open with O_PATH | O_NOFOLLOW | O_CLOEXEC first so a symlink is never followed and a
    // FIFO/device never blocks open(). Verify S_ISREG before reopening /proc/self/fd/<path_fd>
    // with O_RDONLY | O_CLOEXEC | O_NONBLOCK and checking that dev/ino and S_ISREG still match.
    int path_fd = open(s_path, O_PATH | O_NOFOLLOW | O_CLOEXEC);
    free(s_path);
    if (path_fd < 0) {
        return BLOOD_LINUX_DIALOG_ERR_INVALID_ARG;
    }
    struct stat path_st;
    if (fstat(path_fd, &path_st) != 0 || !S_ISREG(path_st.st_mode)) {
        close(path_fd);
        return BLOOD_LINUX_DIALOG_ERR_INVALID_ARG;
    }
    char proc_fd_path[64];
    int pn = snprintf(proc_fd_path, sizeof(proc_fd_path), "/proc/self/fd/%d", path_fd);
    if (pn <= 0 || (size_t)pn >= sizeof(proc_fd_path)) {
        close(path_fd);
        return BLOOD_LINUX_DIALOG_ERR_INVALID_ARG;
    }
    int fd = open(proc_fd_path, O_RDONLY | O_CLOEXEC | O_NONBLOCK);
    close(path_fd);
    if (fd < 0) {
        return BLOOD_LINUX_DIALOG_ERR_INVALID_ARG;
    }
    struct stat st;
    if (fstat(fd, &st) != 0 || !S_ISREG(st.st_mode) ||
        st.st_dev != path_st.st_dev || st.st_ino != path_st.st_ino) {
        close(fd);
        return BLOOD_LINUX_DIALOG_ERR_INVALID_ARG;
    }

    sd_bus *bus = NULL;
    int r = sd_bus_open_user(&bus);
    if (r < 0 || !bus) {
        close(fd);
        return BLOOD_LINUX_DIALOG_ERR_NO_PORTAL;
    }

    WlForeignParent wl_fp = { 0 };
    char parent_win[256];
    format_parent_window(&surf, has_surf, &wl_fp, parent_win, sizeof(parent_win));

    char token[64];
    next_handle_token(token, sizeof(token));

    sd_bus_message *msg = NULL;
    sd_bus_message *reply = NULL;
    sd_bus_error err = SD_BUS_ERROR_NULL;
    int32_t rc = BLOOD_LINUX_DIALOG_ERR_FAILED;

    r = sd_bus_message_new_method_call(
        bus, &msg, PORTAL_BUS_NAME, PORTAL_OBJECT_PATH, PORTAL_IFACE_OPEN_URI, "OpenDirectory"
    );
    if (r >= 0) r = sd_bus_message_append(msg, "sh", parent_win, fd);
    if (r >= 0) r = sd_bus_message_open_container(msg, 'a', "{sv}");
    if (r >= 0) r = append_dict_string(msg, "handle_token", token);
    if (r >= 0) r = sd_bus_message_close_container(msg);
    if (r >= 0) {
        r = sd_bus_call(bus, msg, PORTAL_OPEN_URI_USEC, &err, &reply);
        if (r >= 0) {
            rc = BLOOD_LINUX_DIALOG_OK;
        } else {
            rc = map_dbus_error(&err, r);
        }
    }

    sd_bus_error_free(&err);
    sd_bus_message_unref(reply);
    sd_bus_message_unref(msg);
    wl_foreign_release(&wl_fp);
    sd_bus_flush_close_unref(bus);
    close(fd);
    return rc;
}

// Notification stub: Zonda's Rust UI does not send desktop notifications.
int32_t blood_linux_notify(
    const uint8_t *title, uint64_t title_len,
    const uint8_t *body, uint64_t body_len,
    uint32_t has_subtitle, const uint8_t *subtitle, uint64_t subtitle_len,
    uint32_t has_identifier, const uint8_t *identifier, uint64_t identifier_len
) {
    (void)title; (void)title_len; (void)body; (void)body_len;
    (void)has_subtitle; (void)subtitle; (void)subtitle_len;
    (void)has_identifier; (void)identifier; (void)identifier_len;
    errno = ENOSYS;
    return BLOOD_LINUX_DIALOG_ERR_UNSUPPORTED;
}

#else

int32_t blood_linux_dialog_open(
    uint64_t host,
    const uint8_t *title, uint64_t title_len,
    const uint8_t *prompt, uint64_t prompt_len,
    const uint8_t *dir, uint64_t dir_len,
    const uint8_t *exts_nl, uint64_t exts_nl_len,
    uint32_t flags
) {
    (void)host; (void)title; (void)title_len; (void)prompt; (void)prompt_len;
    (void)dir; (void)dir_len; (void)exts_nl; (void)exts_nl_len; (void)flags;
    errno = ENOSYS;
    return BLOOD_LINUX_DIALOG_ERR_UNSUPPORTED;
}

int32_t blood_linux_dialog_save(
    uint64_t host,
    const uint8_t *title, uint64_t title_len,
    const uint8_t *prompt, uint64_t prompt_len,
    const uint8_t *dir, uint64_t dir_len,
    const uint8_t *default_name, uint64_t default_name_len,
    const uint8_t *exts_nl, uint64_t exts_nl_len
) {
    (void)host; (void)title; (void)title_len; (void)prompt; (void)prompt_len;
    (void)dir; (void)dir_len; (void)default_name; (void)default_name_len;
    (void)exts_nl; (void)exts_nl_len;
    errno = ENOSYS;
    return BLOOD_LINUX_DIALOG_ERR_UNSUPPORTED;
}

int32_t blood_linux_dialog_poll(uint64_t host, uint64_t *out_token, uint64_t *out_len) {
    (void)host;
    if (out_token) *out_token = 0uLL;
    if (out_len) *out_len = 0uLL;
    errno = ENOSYS;
    return BLOOD_LINUX_DIALOG_ERR_UNSUPPORTED;
}

int32_t blood_linux_dialog_cancel(uint64_t host) {
    (void)host;
    errno = ENOSYS;
    return BLOOD_LINUX_DIALOG_ERR_UNSUPPORTED;
}

uint64_t blood_linux_dialog_result_copy(uint64_t token, uint8_t *out, uint64_t out_cap) {
    (void)token; (void)out; (void)out_cap;
    errno = ENOSYS;
    return 0uLL;
}

void blood_linux_dialog_result_free(uint64_t token) {
    (void)token;
}

int32_t blood_linux_open_url(uint64_t host, const uint8_t *url, uint64_t url_len) {
    (void)host; (void)url; (void)url_len;
    errno = ENOSYS;
    return BLOOD_LINUX_DIALOG_ERR_UNSUPPORTED;
}

int32_t blood_linux_reveal_file(uint64_t host, const uint8_t *path, uint64_t path_len) {
    (void)host; (void)path; (void)path_len;
    errno = ENOSYS;
    return BLOOD_LINUX_DIALOG_ERR_UNSUPPORTED;
}

int32_t blood_linux_notify(
    const uint8_t *title, uint64_t title_len,
    const uint8_t *body, uint64_t body_len,
    uint32_t has_subtitle, const uint8_t *subtitle, uint64_t subtitle_len,
    uint32_t has_identifier, const uint8_t *identifier, uint64_t identifier_len
) {
    (void)title; (void)title_len; (void)body; (void)body_len;
    (void)has_subtitle; (void)subtitle; (void)subtitle_len;
    (void)has_identifier; (void)identifier; (void)identifier_len;
    errno = ENOSYS;
    return BLOOD_LINUX_DIALOG_ERR_UNSUPPORTED;
}

#endif

// Unified cross-platform desktop dialog/URL/reveal/notify wrappers forwarding to Linux portal impl.
int32_t blood_ui_dialog_open(
    uint64_t host,
    const uint8_t *title, uint64_t title_len,
    const uint8_t *prompt, uint64_t prompt_len,
    const uint8_t *dir, uint64_t dir_len,
    const uint8_t *exts_nl, uint64_t exts_nl_len,
    uint32_t flags
) {
    return blood_linux_dialog_open(host, title, title_len, prompt, prompt_len, dir, dir_len, exts_nl, exts_nl_len, flags);
}

int32_t blood_ui_dialog_save(
    uint64_t host,
    const uint8_t *title, uint64_t title_len,
    const uint8_t *prompt, uint64_t prompt_len,
    const uint8_t *dir, uint64_t dir_len,
    const uint8_t *default_name, uint64_t default_name_len,
    const uint8_t *exts_nl, uint64_t exts_nl_len
) {
    return blood_linux_dialog_save(host, title, title_len, prompt, prompt_len, dir, dir_len, default_name, default_name_len, exts_nl, exts_nl_len);
}

int32_t blood_ui_dialog_poll(uint64_t host, uint64_t *out_token, uint64_t *out_len) {
    return blood_linux_dialog_poll(host, out_token, out_len);
}

int32_t blood_ui_dialog_cancel(uint64_t host) {
    return blood_linux_dialog_cancel(host);
}

uint64_t blood_ui_dialog_result_copy(uint64_t token, uint8_t *out, uint64_t out_cap) {
    return blood_linux_dialog_result_copy(token, out, out_cap);
}

void blood_ui_dialog_result_free(uint64_t token) {
    blood_linux_dialog_result_free(token);
}

int32_t blood_ui_open_url(uint64_t host, const uint8_t *url, uint64_t url_len) {
    return blood_linux_open_url(host, url, url_len);
}

int32_t blood_ui_reveal_file(uint64_t host, const uint8_t *path, uint64_t path_len) {
    return blood_linux_reveal_file(host, path, path_len);
}

int32_t blood_ui_notify(
    const uint8_t *title, uint64_t title_len,
    const uint8_t *body, uint64_t body_len,
    uint32_t has_subtitle, const uint8_t *subtitle, uint64_t subtitle_len,
    uint32_t has_identifier, const uint8_t *identifier, uint64_t identifier_len
) {
    return blood_linux_notify(title, title_len, body, body_len, has_subtitle, subtitle, subtitle_len, has_identifier, identifier, identifier_len);
}
