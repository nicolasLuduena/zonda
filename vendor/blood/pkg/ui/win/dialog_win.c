// Windows native desktop dialog, URL open, and file reveal integration (pkg/ui/win/dialog_win.c):
// - Non-blocking COM IFileOpenDialog / IFileSaveDialog running on a dedicated STA worker thread
//   parented to the shell's HWND so the UI thread keeps drawing while open.
// - Strict RFC 3986 http:// / https:// validation + ShellExecuteW.
// - Regular non-reparse-point file validation + SHOpenFolderAndSelectItems.
// - Notification stub returning DLG_ERR_UNSUPPORTED (-1).
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef NOMINMAX
#define NOMINMAX
#endif
#ifndef UNICODE
#define UNICODE
#endif
#ifndef _UNICODE
#define _UNICODE
#endif
#ifndef COBJMACROS
#define COBJMACROS
#endif

#include <windows.h>
#include <objbase.h>
#include <shobjidl.h>
#include <shlobj.h>
#include <shellapi.h>
#include <process.h>
#include <errno.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include "ui_win.h"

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

// ---- Shared strict UTF-8, extension, URL, and path validation ----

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

static bool dlg_utf8_to_wide_alloc(const uint8_t *ptr, uint64_t len, uint64_t max_len, WCHAR **out) {
    *out = NULL;
    if (len == 0uLL) return true;
    if (!ptr || len > max_len || len > 0x7FFFFFFFuLL) return false;
    size_t n = (size_t)len;
    if (memchr(ptr, 0, n) != NULL || !dlg_valid_utf8(ptr, n)) return false;
    int need = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, (const char *)ptr, (int)n, NULL, 0);
    if (need <= 0) return false;
    WCHAR *w = (WCHAR *)malloc(((size_t)need + 1u) * sizeof(WCHAR));
    if (!w) return false;
    if (MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, (const char *)ptr, (int)n, w, need) != need) {
        free(w);
        return false;
    }
    w[need] = 0;
    *out = w;
    return true;
}

static bool dlg_wide_to_utf8_alloc(const WCHAR *w, uint8_t **out, size_t *out_len) {
    *out = NULL;
    *out_len = 0u;
    if (!w || w[0] == 0) return false;
    int need = WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, w, -1, NULL, 0, NULL, NULL);
    if (need <= 1) return false;
    uint8_t *buf = (uint8_t *)malloc((size_t)need);
    if (!buf) return false;
    if (WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, w, -1, (char *)buf, need, NULL, NULL) != need) {
        free(buf);
        return false;
    }
    *out = buf;
    *out_len = (size_t)(need - 1);
    return true;
}

static bool dlg_valid_default_name(const uint8_t *ptr, uint64_t len) {
    if (len == 0uLL) return true;
    if (!ptr || len > DLG_MAX_INPUT_BYTES) return false;
    size_t n = (size_t)len;
    if (n == 1u && ptr[0] == '.') return false;
    if (n == 2u && ptr[0] == '.' && ptr[1] == '.') return false;
    for (size_t i = 0u; i < n; i++) {
        uint8_t b = ptr[i];
        if (b < 0x20u || b == 0x7Fu || b == '/' || b == '\\') return false;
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
        if (url[i] == (uint8_t)'@') return false;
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

static bool dlg_validate_win_reveal_path(const uint8_t *path, uint64_t len) {
    if (!path || len < 3uLL || len > DLG_MAX_INPUT_BYTES) return false;
    size_t n = (size_t)len;
    if (memchr(path, 0, n) != NULL || !dlg_valid_utf8(path, n)) return false;
    // Require absolute drive-letter path (e.g. C:\... or C:/...); reject UNC/device prefixes.
    bool drive_ok = ((path[0] >= 'A' && path[0] <= 'Z') || (path[0] >= 'a' && path[0] <= 'z')) &&
                    path[1] == ':' && (path[2] == '\\' || path[2] == '/');
    if (!drive_ok) return false;
    size_t i = 3u;
    while (i < n) {
        while (i < n && (path[i] == '\\' || path[i] == '/')) i++;
        size_t s = i;
        while (i < n && path[i] != '\\' && path[i] != '/') i++;
        size_t seg = i - s;
        if (seg == 2u && path[s] == '.' && path[s + 1u] == '.') return false;
    }
    return true;
}

// Builds a single Windows COMDLG_FILTERSPEC semicolon-delimited pattern (e.g. L"*.png;*.jpg").
static bool dlg_build_filter_spec(const uint8_t *ptr, uint64_t len, WCHAR **out_spec, WCHAR **out_def_ext) {
    *out_spec = NULL;
    *out_def_ext = NULL;
    if (len == 0uLL) return true;
    if (!ptr || len > DLG_MAX_INPUT_BYTES) return false;
    size_t n = (size_t)len;
    if (memchr(ptr, 0, n) != NULL || !dlg_valid_utf8(ptr, n)) return false;

    size_t ext_count = 0u;
    size_t cap = n * 4u + 16u;
    char *joined = (char *)malloc(cap);
    if (!joined) return false;
    size_t jlen = 0u;
    size_t first_start = 0u, first_len = 0u;

    size_t start = 0u;
    while (start <= n) {
        size_t end = start;
        while (end < n && ptr[end] != (uint8_t)'\n') end++;
        size_t seg = end - start;
        if (seg == 0u || seg > 64u || ext_count >= DLG_MAX_EXTS) {
            free(joined);
            return false;
        }
        for (size_t i = start; i < end; i++) {
            uint8_t b = ptr[i];
            if (b <= 0x20u || b == 0x7Fu || b == '.' || b == '/' || b == '\\' ||
                b == '*' || b == '?' || b == '[' || b == ']' || b == ';') {
                free(joined);
                return false;
            }
        }
        if (ext_count == 0u) { first_start = start; first_len = seg; }
        if (ext_count > 0u) joined[jlen++] = ';';
        joined[jlen++] = '*';
        joined[jlen++] = '.';
        memcpy(joined + jlen, ptr + start, seg);
        jlen += seg;
        ext_count++;
        if (end == n) break;
        start = end + 1u;
    }
    joined[jlen] = '\0';

    bool ok = dlg_utf8_to_wide_alloc((const uint8_t *)joined, (uint64_t)jlen, DLG_MAX_INPUT_BYTES, out_spec);
    free(joined);
    if (!ok) return false;
    if (first_len > 0u) {
        if (!dlg_utf8_to_wide_alloc(ptr + first_start, (uint64_t)first_len, 64uLL, out_def_ext)) {
            free(*out_spec);
            *out_spec = NULL;
            return false;
        }
    }
    return true;
}

// ---- ABA-safe result token table & worker-thread active dialog state ----

typedef struct {
    bool     used;
    uint32_t gen;
    uint8_t *bytes;
    size_t   len;
} WinResultSlot;

typedef enum {
    WIN_DLG_IDLE = 0,
    WIN_DLG_PENDING = 1,
    WIN_DLG_DONE = 2,
} WinDlgState;

typedef struct {
    bool        used;
    uint64_t    host;
    uint64_t    seq;
    WinDlgState state;
    int32_t     status;
    uint8_t    *result_bytes;
    size_t      result_len;
    DWORD       worker_tid;
    HANDLE      worker_handle;
    bool        cancelled;
} WinActiveDialog;

typedef struct {
    uint64_t host;
    uint64_t seq;
    HWND     owner_hwnd;
    bool     is_save;
    uint32_t flags;
    WCHAR   *title;
    WCHAR   *prompt;
    WCHAR   *dir;
    WCHAR   *default_name;
    WCHAR   *filter_spec;
    WCHAR   *default_ext;
} WinDlgJob;

static SRWLOCK         g_win_dlg_lock = SRWLOCK_INIT;
static WinResultSlot   g_win_results[DLG_RESULT_SLOTS];
static WinActiveDialog g_win_active[DLG_ACTIVE_SLOTS];
static uint64_t        g_win_dlg_seq = 1uLL;
static bool            g_win_hook_installed = false;

static void win_dlg_job_free(WinDlgJob *job) {
    if (!job) return;
    free(job->title);
    free(job->prompt);
    free(job->dir);
    free(job->default_name);
    free(job->filter_spec);
    free(job->default_ext);
    free(job);
}

static WinActiveDialog *win_dlg_find_locked(uint64_t host) {
    for (uint32_t i = 0u; i < DLG_ACTIVE_SLOTS; i++) {
        if (g_win_active[i].used && g_win_active[i].host == host) return &g_win_active[i];
    }
    return NULL;
}

static BOOL CALLBACK win_close_thread_dlg_cb(HWND hw, LPARAM lp) {
    (void)lp;
    PostMessageW(hw, WM_CLOSE, 0, 0);
    return TRUE;
}

static void win_dlg_cancel_slot_locked(WinActiveDialog *d, DWORD *out_tid, HANDLE *out_handle) {
    *out_tid = d->worker_tid;
    *out_handle = d->worker_handle;
    d->worker_handle = NULL;
    d->worker_tid = 0u;
    d->cancelled = true;
    free(d->result_bytes);
    d->result_bytes = NULL;
    d->result_len = 0u;
    d->used = false;
    d->state = WIN_DLG_IDLE;
}

static void win_dlg_on_shell_close(uint64_t host) {
    DWORD tid = 0u;
    HANDLE th = NULL;
    AcquireSRWLockExclusive(&g_win_dlg_lock);
    WinActiveDialog *d = win_dlg_find_locked(host);
    if (d) win_dlg_cancel_slot_locked(d, &tid, &th);
    ReleaseSRWLockExclusive(&g_win_dlg_lock);
    if (tid != 0u) EnumThreadWindows(tid, win_close_thread_dlg_cb, 0);
    if (th) CloseHandle(th);
}

static void win_ensure_close_hook(void) {
    AcquireSRWLockExclusive(&g_win_dlg_lock);
    if (!g_win_hook_installed) {
        g_win_hook_installed = true;
        ui_win_dialog_set_close_hook(win_dlg_on_shell_close);
    }
    ReleaseSRWLockExclusive(&g_win_dlg_lock);
}

static bool win_result_store(uint8_t *bytes, size_t len, uint64_t *out_token, uint64_t *out_len) {
    *out_token = 0uLL;
    *out_len = 0uLL;
    if (!bytes || len == 0u || len > DLG_MAX_RESULT_BYTES) {
        free(bytes);
        return false;
    }
    AcquireSRWLockExclusive(&g_win_dlg_lock);
    for (uint32_t i = 0u; i < DLG_RESULT_SLOTS; i++) {
        if (!g_win_results[i].used) {
            g_win_results[i].gen++;
            if (g_win_results[i].gen == 0u) g_win_results[i].gen = 1u;
            g_win_results[i].used = true;
            g_win_results[i].bytes = bytes;
            g_win_results[i].len = len;
            *out_token = ((uint64_t)g_win_results[i].gen << 32) | (uint64_t)(i + 1u);
            *out_len = (uint64_t)len;
            ReleaseSRWLockExclusive(&g_win_dlg_lock);
            return true;
        }
    }
    ReleaseSRWLockExclusive(&g_win_dlg_lock);
    free(bytes);
    return false;
}

static bool append_shell_item_path(IShellItem *item, uint8_t **buf, size_t *len, size_t *cap, bool need_sep) {
    PWSTR wpath = NULL;
    HRESULT hr = IShellItem_GetDisplayName(item, SIGDN_FILESYSPATH, &wpath);
    if (FAILED(hr) || !wpath) return false;
    uint8_t *u8 = NULL;
    size_t u8_len = 0u;
    bool ok = dlg_wide_to_utf8_alloc(wpath, &u8, &u8_len);
    CoTaskMemFree(wpath);
    if (!ok || u8_len == 0u) { free(u8); return false; }

    size_t add = (need_sep ? 1u : 0u) + u8_len;
    if (add > DLG_MAX_RESULT_BYTES || *len > DLG_MAX_RESULT_BYTES - add) {
        free(u8);
        return false;
    }
    size_t need = *len + add;
    if (need > *cap) {
        size_t ncap = *cap ? *cap * 2u : 512u;
        while (ncap < need) ncap *= 2u;
        if (ncap > DLG_MAX_RESULT_BYTES) ncap = DLG_MAX_RESULT_BYTES;
        uint8_t *nb = (uint8_t *)realloc(*buf, ncap);
        if (!nb) { free(u8); return false; }
        *buf = nb;
        *cap = ncap;
    }
    if (need_sep) (*buf)[(*len)++] = 0u;
    memcpy(*buf + *len, u8, u8_len);
    *len += u8_len;
    free(u8);
    return true;
}

static unsigned __stdcall win_dlg_worker_proc(void *arg) {
    WinDlgJob *job = (WinDlgJob *)arg;
    int32_t status = DLG_ERR_FAILED;
    uint8_t *res_buf = NULL;
    size_t res_len = 0u;
    size_t res_cap = 0u;

    HRESULT com_hr = CoInitializeEx(NULL, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
    bool com_inited = SUCCEEDED(com_hr);

    IFileDialog *fd = NULL;
    HRESULT hr = CoCreateInstance(
        job->is_save ? &CLSID_FileSaveDialog : &CLSID_FileOpenDialog,
        NULL, CLSCTX_INPROC_SERVER,
        job->is_save ? &IID_IFileSaveDialog : &IID_IFileOpenDialog,
        (void **)&fd
    );
    if (SUCCEEDED(hr) && fd) {
        DWORD opts = 0u;
        if (SUCCEEDED(IFileDialog_GetOptions(fd, &opts))) {
            opts |= FOS_FORCEFILESYSTEM | FOS_NOCHANGEDIR;
            if (!job->is_save) {
                opts |= FOS_PATHMUSTEXIST | FOS_FILEMUSTEXIST;
                if ((job->flags & DLG_OPEN_DIRS) != 0u) opts |= FOS_PICKFOLDERS;
                if ((job->flags & DLG_OPEN_MULTI) != 0u) opts |= FOS_ALLOWMULTISELECT;
            } else {
                opts |= FOS_OVERWRITEPROMPT;
            }
            (void)IFileDialog_SetOptions(fd, opts);
        }
        if (job->title) (void)IFileDialog_SetTitle(fd, job->title);
        if (job->prompt) (void)IFileDialog_SetOkButtonLabel(fd, job->prompt);
        if (job->is_save && job->default_name) (void)IFileDialog_SetFileName(fd, job->default_name);
        if (job->dir) {
            IShellItem *folder = NULL;
            if (SUCCEEDED(SHCreateItemFromParsingName(job->dir, NULL, &IID_IShellItem, (void **)&folder)) && folder) {
                (void)IFileDialog_SetFolder(fd, folder);
                IShellItem_Release(folder);
            }
        }
        if (job->filter_spec && !(job->flags & DLG_OPEN_DIRS)) {
            COMDLG_FILTERSPEC specs[2] = {
                { L"Supported Files", job->filter_spec },
                { L"All Files", L"*.*" },
            };
            (void)IFileDialog_SetFileTypes(fd, 2u, specs);
            (void)IFileDialog_SetFileTypeIndex(fd, 1u);
            if (job->is_save && job->default_ext) {
                (void)IFileDialog_SetDefaultExtension(fd, job->default_ext);
            }
        }

        hr = IFileDialog_Show(fd, job->owner_hwnd);
        if (SUCCEEDED(hr)) {
            if (!job->is_save && (job->flags & DLG_OPEN_MULTI) != 0u) {
                IFileOpenDialog *fod = NULL;
                if (SUCCEEDED(IFileDialog_QueryInterface(fd, &IID_IFileOpenDialog, (void **)&fod)) && fod) {
                    IShellItemArray *arr = NULL;
                    if (SUCCEEDED(IFileOpenDialog_GetResults(fod, &arr)) && arr) {
                        DWORD count = 0u;
                        if (SUCCEEDED(IShellItemArray_GetCount(arr, &count)) && count > 0u) {
                            bool all_ok = true;
                            for (DWORD i = 0u; i < count; i++) {
                                IShellItem *it = NULL;
                                if (FAILED(IShellItemArray_GetItemAt(arr, i, &it)) || !it) { all_ok = false; break; }
                                bool ok = append_shell_item_path(it, &res_buf, &res_len, &res_cap, i > 0u);
                                IShellItem_Release(it);
                                if (!ok) { all_ok = false; break; }
                            }
                            if (all_ok && res_len > 0u) status = DLG_OK;
                        }
                        IShellItemArray_Release(arr);
                    }
                    IFileOpenDialog_Release(fod);
                }
            } else {
                IShellItem *item = NULL;
                if (SUCCEEDED(IFileDialog_GetResult(fd, &item)) && item) {
                    if (append_shell_item_path(item, &res_buf, &res_len, &res_cap, false) && res_len > 0u) {
                        status = DLG_OK;
                    }
                    IShellItem_Release(item);
                }
            }
        } else if (hr == HRESULT_FROM_WIN32(ERROR_CANCELLED)) {
            status = DLG_CANCELLED;
        }
        IFileDialog_Release(fd);
    }

    if (com_inited) CoUninitialize();

    AcquireSRWLockExclusive(&g_win_dlg_lock);
    WinActiveDialog *d = win_dlg_find_locked(job->host);
    if (d && d->seq == job->seq && d->state == WIN_DLG_PENDING && !d->cancelled) {
        d->state = WIN_DLG_DONE;
        d->status = status;
        d->result_bytes = res_buf;
        d->result_len = res_len;
        res_buf = NULL;
    }
    ReleaseSRWLockExclusive(&g_win_dlg_lock);
    if (job->host != 0uLL) (void)ui_win_post_wake(job->host);
    free(res_buf);
    win_dlg_job_free(job);
    return 0u;
}

static int32_t win_start_dialog(
    uint64_t host, bool is_save,
    const uint8_t *title, uint64_t title_len,
    const uint8_t *prompt, uint64_t prompt_len,
    const uint8_t *dir, uint64_t dir_len,
    const uint8_t *default_name, uint64_t default_name_len,
    const uint8_t *exts_nl, uint64_t exts_nl_len,
    uint32_t flags
) {
    win_ensure_close_hook();
    if (!is_save) {
        bool want_files = (flags & DLG_OPEN_FILES) != 0u;
        bool want_dirs = (flags & DLG_OPEN_DIRS) != 0u;
        if ((flags & ~(DLG_OPEN_FILES | DLG_OPEN_DIRS | DLG_OPEN_MULTI)) != 0u) return DLG_ERR_INVALID_ARG;
        if (!want_files && !want_dirs) return DLG_ERR_INVALID_ARG;
        if (want_files && want_dirs) return DLG_ERR_UNSUPPORTED;
    }
    if (host != 0uLL && !ui_win_shell_alive(host)) return DLG_ERR_CLOSED;
    if (!dlg_valid_default_name(default_name, default_name_len)) return DLG_ERR_INVALID_ARG;

    WinDlgJob *job = (WinDlgJob *)calloc(1u, sizeof(*job));
    if (!job) return DLG_ERR_FAILED;
    job->host = host;
    job->owner_hwnd = host != 0uLL ? (HWND)ui_win_hwnd_for_host(host) : NULL;
    job->is_save = is_save;
    job->flags = flags;

    if (!dlg_utf8_to_wide_alloc(title, title_len, DLG_MAX_INPUT_BYTES, &job->title) ||
        !dlg_utf8_to_wide_alloc(prompt, prompt_len, DLG_MAX_INPUT_BYTES, &job->prompt) ||
        !dlg_utf8_to_wide_alloc(dir, dir_len, DLG_MAX_INPUT_BYTES, &job->dir) ||
        !dlg_utf8_to_wide_alloc(default_name, default_name_len, DLG_MAX_INPUT_BYTES, &job->default_name) ||
        !dlg_build_filter_spec(exts_nl, exts_nl_len, &job->filter_spec, &job->default_ext)) {
        win_dlg_job_free(job);
        return DLG_ERR_INVALID_ARG;
    }

    AcquireSRWLockExclusive(&g_win_dlg_lock);
    if (win_dlg_find_locked(host) != NULL) {
        ReleaseSRWLockExclusive(&g_win_dlg_lock);
        win_dlg_job_free(job);
        return DLG_ERR_BUSY;
    }
    WinActiveDialog *slot = NULL;
    for (uint32_t i = 0u; i < DLG_ACTIVE_SLOTS; i++) {
        if (!g_win_active[i].used) { slot = &g_win_active[i]; break; }
    }
    if (!slot) {
        ReleaseSRWLockExclusive(&g_win_dlg_lock);
        win_dlg_job_free(job);
        return DLG_ERR_BUSY;
    }
    uint64_t seq = ++g_win_dlg_seq;
    job->seq = seq;
    unsigned tid = 0u;
    uintptr_t th = _beginthreadex(NULL, 0u, win_dlg_worker_proc, job, 0u, &tid);
    if (th == 0u) {
        ReleaseSRWLockExclusive(&g_win_dlg_lock);
        win_dlg_job_free(job);
        return DLG_ERR_FAILED;
    }
    memset(slot, 0, sizeof(*slot));
    slot->used = true;
    slot->host = host;
    slot->seq = seq;
    slot->state = WIN_DLG_PENDING;
    slot->status = DLG_PENDING;
    slot->worker_tid = (DWORD)tid;
    slot->worker_handle = (HANDLE)th;
    ReleaseSRWLockExclusive(&g_win_dlg_lock);
    return DLG_PENDING;
}

int32_t blood_ui_dialog_open(
    uint64_t host,
    const uint8_t *title, uint64_t title_len,
    const uint8_t *prompt, uint64_t prompt_len,
    const uint8_t *dir, uint64_t dir_len,
    const uint8_t *exts_nl, uint64_t exts_nl_len,
    uint32_t flags
) {
    return win_start_dialog(host, false, title, title_len, prompt, prompt_len, dir, dir_len, NULL, 0uLL, exts_nl, exts_nl_len, flags);
}

int32_t blood_ui_dialog_save(
    uint64_t host,
    const uint8_t *title, uint64_t title_len,
    const uint8_t *prompt, uint64_t prompt_len,
    const uint8_t *dir, uint64_t dir_len,
    const uint8_t *default_name, uint64_t default_name_len,
    const uint8_t *exts_nl, uint64_t exts_nl_len
) {
    return win_start_dialog(host, true, title, title_len, prompt, prompt_len, dir, dir_len, default_name, default_name_len, exts_nl, exts_nl_len, 0u);
}

int32_t blood_ui_dialog_poll(uint64_t host, uint64_t *out_token, uint64_t *out_len) {
    if (!out_token || !out_len || out_token == out_len) return DLG_ERR_INVALID_ARG;
    *out_token = 0uLL;
    *out_len = 0uLL;
    if (host != 0uLL && !ui_win_shell_alive(host)) {
        win_dlg_on_shell_close(host);
        return DLG_ERR_CLOSED;
    }
    AcquireSRWLockExclusive(&g_win_dlg_lock);
    WinActiveDialog *d = win_dlg_find_locked(host);
    if (!d) {
        ReleaseSRWLockExclusive(&g_win_dlg_lock);
        return DLG_ERR_INVALID_ARG;
    }
    if (d->state == WIN_DLG_PENDING) {
        ReleaseSRWLockExclusive(&g_win_dlg_lock);
        return DLG_PENDING;
    }
    int32_t st = d->status;
    uint8_t *bytes = d->result_bytes;
    size_t len = d->result_len;
    HANDLE th = d->worker_handle;
    d->result_bytes = NULL;
    d->result_len = 0u;
    d->worker_handle = NULL;
    d->used = false;
    d->state = WIN_DLG_IDLE;
    ReleaseSRWLockExclusive(&g_win_dlg_lock);

    if (th) CloseHandle(th);
    if (st == DLG_OK) {
        if (!win_result_store(bytes, len, out_token, out_len)) return DLG_ERR_FAILED;
    } else {
        free(bytes);
    }
    return st;
}

int32_t blood_ui_dialog_cancel(uint64_t host) {
    DWORD tid = 0u;
    HANDLE th = NULL;
    AcquireSRWLockExclusive(&g_win_dlg_lock);
    WinActiveDialog *d = win_dlg_find_locked(host);
    if (!d) {
        ReleaseSRWLockExclusive(&g_win_dlg_lock);
        return DLG_ERR_INVALID_ARG;
    }
    win_dlg_cancel_slot_locked(d, &tid, &th);
    ReleaseSRWLockExclusive(&g_win_dlg_lock);
    if (tid != 0u) EnumThreadWindows(tid, win_close_thread_dlg_cb, 0);
    if (th) CloseHandle(th);
    return DLG_OK;
}

uint64_t blood_ui_dialog_result_copy(uint64_t token, uint8_t *out, uint64_t out_cap) {
    if (token == 0uLL || !out || out_cap == 0uLL) return 0uLL;
    uint32_t idx = (uint32_t)(token & 0xFFFFFFFFuLL);
    uint32_t gen = (uint32_t)(token >> 32);
    if (idx == 0u || idx > DLG_RESULT_SLOTS) return 0uLL;
    AcquireSRWLockShared(&g_win_dlg_lock);
    WinResultSlot *slot = &g_win_results[idx - 1u];
    uint64_t copied = 0uLL;
    if (slot->used && slot->gen == gen && slot->bytes && slot->len <= out_cap) {
        memcpy(out, slot->bytes, slot->len);
        copied = (uint64_t)slot->len;
    }
    ReleaseSRWLockShared(&g_win_dlg_lock);
    return copied;
}

void blood_ui_dialog_result_free(uint64_t token) {
    if (token == 0uLL) return;
    uint32_t idx = (uint32_t)(token & 0xFFFFFFFFuLL);
    uint32_t gen = (uint32_t)(token >> 32);
    if (idx == 0u || idx > DLG_RESULT_SLOTS) return;
    AcquireSRWLockExclusive(&g_win_dlg_lock);
    WinResultSlot *slot = &g_win_results[idx - 1u];
    if (slot->used && slot->gen == gen) {
        free(slot->bytes);
        slot->bytes = NULL;
        slot->len = 0u;
        slot->used = false;
    }
    ReleaseSRWLockExclusive(&g_win_dlg_lock);
}

int32_t blood_ui_open_url(uint64_t host, const uint8_t *url, uint64_t url_len) {
    if (!dlg_validate_http_url(url, url_len)) return DLG_ERR_INVALID_URL;
    if (host != 0uLL && !ui_win_shell_alive(host)) return DLG_ERR_CLOSED;
    WCHAR *wurl = NULL;
    if (!dlg_utf8_to_wide_alloc(url, url_len, DLG_MAX_URL_BYTES, &wurl) || !wurl) return DLG_ERR_INVALID_URL;
    HWND hwnd = host != 0uLL ? (HWND)ui_win_hwnd_for_host(host) : NULL;
    HINSTANCE res = ShellExecuteW(hwnd, L"open", wurl, NULL, NULL, SW_SHOWNORMAL);
    free(wurl);
    return ((INT_PTR)res > 32) ? DLG_OK : DLG_ERR_FAILED;
}

int32_t blood_ui_reveal_file(uint64_t host, const uint8_t *path, uint64_t path_len) {
    if (!dlg_validate_win_reveal_path(path, path_len)) return DLG_ERR_INVALID_ARG;
    if (host != 0uLL && !ui_win_shell_alive(host)) return DLG_ERR_CLOSED;
    WCHAR *wpath = NULL;
    if (!dlg_utf8_to_wide_alloc(path, path_len, DLG_MAX_INPUT_BYTES, &wpath) || !wpath) return DLG_ERR_INVALID_ARG;
    // Normalize forward slashes to backslashes for Windows shell APIs.
    for (WCHAR *p = wpath; *p; p++) {
        if (*p == L'/') *p = L'\\';
    }
    DWORD attrs = GetFileAttributesW(wpath);
    if (attrs == INVALID_FILE_ATTRIBUTES ||
        (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0u ||
        (attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0u) {
        free(wpath);
        return DLG_ERR_INVALID_ARG;
    }
    HANDLE fh = CreateFileW(
        wpath, FILE_READ_ATTRIBUTES,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        NULL, OPEN_EXISTING, FILE_FLAG_OPEN_REPARSE_POINT, NULL
    );
    if (fh == INVALID_HANDLE_VALUE) {
        free(wpath);
        return DLG_ERR_INVALID_ARG;
    }
    DWORD ftype = GetFileType(fh);
    BY_HANDLE_FILE_INFORMATION fi;
    bool ok_file = (ftype == FILE_TYPE_DISK) && GetFileInformationByHandle(fh, &fi) &&
                   (fi.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT)) == 0u;
    CloseHandle(fh);
    if (!ok_file) {
        free(wpath);
        return DLG_ERR_INVALID_ARG;
    }

    HRESULT com_hr = CoInitializeEx(NULL, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
    bool com_inited = SUCCEEDED(com_hr);
    PIDLIST_ABSOLUTE pidl = ILCreateFromPathW(wpath);
    free(wpath);
    if (!pidl) {
        if (com_inited) CoUninitialize();
        return DLG_ERR_FAILED;
    }
    HRESULT hr = SHOpenFolderAndSelectItems(pidl, 0u, NULL, 0u);
    ILFree(pidl);
    if (com_inited) CoUninitialize();
    return SUCCEEDED(hr) ? DLG_OK : DLG_ERR_FAILED;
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

#define WIN_CLIP_MIME_MAX ((size_t)(25u * 1024u * 1024u))

static bool win_clip_open_retry(HWND hwnd) {
    static const DWORD k_delays_ms[] = { 1u, 2u, 4u, 8u, 16u };
    const size_t retries = sizeof(k_delays_ms) / sizeof(k_delays_ms[0]);
    for (size_t attempt = 0u; ; attempt++) {
        if (OpenClipboard(hwnd)) return true;
        if (attempt >= retries || GetLastError() != ERROR_ACCESS_DENIED) return false;
        Sleep(k_delays_ms[attempt]);
    }
}

static uint64_t win_clip_copy(const uint8_t *src, size_t len, uint8_t *out, uint64_t cap) {
    if (!src || len == 0u || len > WIN_CLIP_MIME_MAX) return 0uLL;
    if (!out || cap == 0uLL) return (uint64_t)len;
    if ((uint64_t)len > cap) return 0uLL;
    memcpy(out, src, len);
    if ((uint64_t)len < cap) out[len] = 0u;
    return (uint64_t)len;
}

static bool win_clip_append_type(char *buf, size_t cap, size_t *len_io, const char *name) {
    size_t nl = strlen(name);
    size_t sep = (*len_io > 0u) ? 1u : 0u;
    if (*len_io + sep + nl + 1u > cap) return false;
    if (sep) buf[(*len_io)++] = '\n';
    memcpy(buf + *len_io, name, nl);
    *len_io += nl;
    buf[*len_io] = '\0';
    return true;
}

static bool win_clip_append_bytes(uint8_t **buf, size_t *len, size_t *cap, const uint8_t *src, size_t n) {
    if (n == 0u) return true;
    if (n > WIN_CLIP_MIME_MAX - *len) return false;
    size_t need = *len + n;
    if (need > *cap) {
        size_t ncap = (*cap > 0u) ? *cap : 512u;
        while (ncap < need) {
            if (ncap >= WIN_CLIP_MIME_MAX / 2u) { ncap = WIN_CLIP_MIME_MAX; break; }
            ncap *= 2u;
        }
        uint8_t *nb = (uint8_t *)realloc(*buf, ncap);
        if (!nb) return false;
        *buf = nb;
        *cap = ncap;
    }
    memcpy(*buf + *len, src, n);
    *len = need;
    return true;
}

static bool win_clip_is_local_drive_path(const char *utf8_path, size_t plen) {
    if (!utf8_path || plen < 3u) return false;
    uint8_t d = (uint8_t)utf8_path[0];
    bool is_alpha = (d >= (uint8_t)'a' && d <= (uint8_t)'z') || (d >= (uint8_t)'A' && d <= (uint8_t)'Z');
    return is_alpha && utf8_path[1] == ':' && (utf8_path[2] == '\\' || utf8_path[2] == '/');
}

static bool win_clip_append_uri(uint8_t **buf, size_t *len, size_t *cap, const char *utf8_path, size_t plen) {
    // Reject UNC (`\\server\share`) and verbatim device (`\\?\`, `\\.\`) paths; require `[A-Za-z]:\`.
    if (!win_clip_is_local_drive_path(utf8_path, plen)) return true;
    static const char hex[] = "0123456789ABCDEF";
    static const char prefix[] = "file:///";
    if (*len > 0u && !win_clip_append_bytes(buf, len, cap, (const uint8_t *)"\r\n", 2u)) return false;
    if (!win_clip_append_bytes(buf, len, cap, (const uint8_t *)prefix, sizeof(prefix) - 1u)) return false;
    for (size_t i = 0u; i < plen; i++) {
        uint8_t b = (uint8_t)utf8_path[i];
        if (b == (uint8_t)'\\') b = (uint8_t)'/';
        bool safe = (b >= (uint8_t)'a' && b <= (uint8_t)'z') || (b >= (uint8_t)'A' && b <= (uint8_t)'Z') ||
                    (b >= (uint8_t)'0' && b <= (uint8_t)'9') || b == (uint8_t)'/' || b == (uint8_t)':' ||
                    b == (uint8_t)'-' || b == (uint8_t)'.' || b == (uint8_t)'_' || b == (uint8_t)'~';
        if (safe) {
            if (!win_clip_append_bytes(buf, len, cap, &b, 1u)) return false;
        } else {
            uint8_t esc[3] = { (uint8_t)'%', (uint8_t)hex[b >> 4], (uint8_t)hex[b & 0x0Fu] };
            if (!win_clip_append_bytes(buf, len, cap, esc, 3u)) return false;
        }
    }
    return true;
}

uint64_t blood_ui_clipboard_types(uint64_t host, uint8_t *out, uint64_t cap) {
    if (host == 0uLL || !ui_win_shell_alive(host)) return 0uLL;
    HWND hwnd = (HWND)ui_win_hwnd_for_host(host);
    if (!hwnd) return 0uLL;
    if (!win_clip_open_retry(hwnd)) return 0uLL;
    char buf[1024];
    size_t len = 0u;
    buf[0] = '\0';
    if (IsClipboardFormatAvailable(CF_HDROP)) (void)win_clip_append_type(buf, sizeof(buf), &len, "text/uri-list");
    UINT fmt_png = RegisterClipboardFormatW(L"PNG");
    UINT fmt_ipng = RegisterClipboardFormatW(L"image/png");
    if ((fmt_png && IsClipboardFormatAvailable(fmt_png)) || (fmt_ipng && IsClipboardFormatAvailable(fmt_ipng))) {
        (void)win_clip_append_type(buf, sizeof(buf), &len, "image/png");
    }
    UINT fmt_webp = RegisterClipboardFormatW(L"image/webp");
    if (fmt_webp && IsClipboardFormatAvailable(fmt_webp)) (void)win_clip_append_type(buf, sizeof(buf), &len, "image/webp");
    UINT fmt_jfif = RegisterClipboardFormatW(L"JFIF");
    UINT fmt_ijpg = RegisterClipboardFormatW(L"image/jpeg");
    if ((fmt_jfif && IsClipboardFormatAvailable(fmt_jfif)) || (fmt_ijpg && IsClipboardFormatAvailable(fmt_ijpg))) {
        (void)win_clip_append_type(buf, sizeof(buf), &len, "image/jpeg");
    }
    UINT fmt_gif = RegisterClipboardFormatW(L"image/gif");
    if (fmt_gif && IsClipboardFormatAvailable(fmt_gif)) (void)win_clip_append_type(buf, sizeof(buf), &len, "image/gif");
    if (IsClipboardFormatAvailable(CF_DIB) || IsClipboardFormatAvailable(CF_DIBV5)) {
        (void)win_clip_append_type(buf, sizeof(buf), &len, "image/bmp");
    }
    UINT fmt_rtf = RegisterClipboardFormatW(L"Rich Text Format");
    if (fmt_rtf && IsClipboardFormatAvailable(fmt_rtf)) (void)win_clip_append_type(buf, sizeof(buf), &len, "text/rtf");
    if (IsClipboardFormatAvailable(CF_UNICODETEXT)) (void)win_clip_append_type(buf, sizeof(buf), &len, "text/plain;charset=utf-8");
    CloseClipboard();
    return win_clip_copy((const uint8_t *)buf, len, out, cap);
}

static uint64_t win_clip_read_hglobal(UINT fmt, uint8_t *out, uint64_t cap) {
    if (!fmt) return 0uLL;
    HANDLE h = GetClipboardData(fmt);
    if (!h) return 0uLL;
    SIZE_T sz = GlobalSize(h);
    if (sz == 0u || sz > WIN_CLIP_MIME_MAX) return 0uLL;
    const uint8_t *p = (const uint8_t *)GlobalLock(h);
    if (!p) return 0uLL;
    uint64_t ret = win_clip_copy(p, (size_t)sz, out, cap);
    GlobalUnlock(h);
    return ret;
}

uint64_t blood_ui_clipboard_read_mime(uint64_t host, const uint8_t *mime, uint64_t mime_len, uint8_t *out, uint64_t cap) {
    if (host == 0uLL || !ui_win_shell_alive(host) || !mime || mime_len == 0uLL || mime_len >= 128uLL) return 0uLL;
    HWND hwnd = (HWND)ui_win_hwnd_for_host(host);
    if (!hwnd) return 0uLL;
    char mime_str[128];
    memcpy(mime_str, mime, (size_t)mime_len);
    mime_str[mime_len] = '\0';
    if (!win_clip_open_retry(hwnd)) return 0uLL;
    uint64_t ret = 0uLL;
    if (strcmp(mime_str, "text/uri-list") == 0) {
        HANDLE h = GetClipboardData(CF_HDROP);
        if (h) {
            // `CF_HDROP` is an HGLOBAL/HDROP handle locked internally by `DragQueryFileW`;
            // do NOT pass `GlobalLock(h)` as `HDROP`.
            HDROP drop = (HDROP)h;
            UINT count = DragQueryFileW(drop, 0xFFFFFFFFu, NULL, 0u);
            if (count > 64u) count = 64u;
            uint8_t *uri_buf = NULL;
            size_t uri_len = 0u, uri_cap = 0u;
            bool ok = true;
            for (UINT i = 0u; i < count && ok; i++) {
                UINT wlen = DragQueryFileW(drop, i, NULL, 0u);
                if (wlen == 0u || wlen > 32768u) continue;
                WCHAR *wpath = (WCHAR *)malloc(((size_t)wlen + 1u) * sizeof(WCHAR));
                if (!wpath) { ok = false; break; }
                if (DragQueryFileW(drop, i, wpath, wlen + 1u) == wlen) {
                    int u8len = WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, wpath, (int)wlen, NULL, 0, NULL, NULL);
                    if (u8len > 0) {
                        char *u8 = (char *)malloc((size_t)u8len + 1u);
                        if (u8) {
                            if (WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, wpath, (int)wlen, u8, u8len, NULL, NULL) == u8len) {
                                ok = win_clip_append_uri(&uri_buf, &uri_len, &uri_cap, u8, (size_t)u8len);
                            }
                            free(u8);
                        }
                    }
                }
                free(wpath);
            }
            if (ok && uri_buf && uri_len > 0u) ret = win_clip_copy(uri_buf, uri_len, out, cap);
            free(uri_buf);
        }
    } else if (strcmp(mime_str, "image/png") == 0 || strcmp(mime_str, "png") == 0) {
        ret = win_clip_read_hglobal(RegisterClipboardFormatW(L"PNG"), out, cap);
        if (ret == 0uLL) ret = win_clip_read_hglobal(RegisterClipboardFormatW(L"image/png"), out, cap);
    } else if (strcmp(mime_str, "image/webp") == 0 || strcmp(mime_str, "webp") == 0) {
        ret = win_clip_read_hglobal(RegisterClipboardFormatW(L"image/webp"), out, cap);
    } else if (strcmp(mime_str, "image/jpeg") == 0 || strcmp(mime_str, "jfif") == 0) {
        ret = win_clip_read_hglobal(RegisterClipboardFormatW(L"JFIF"), out, cap);
        if (ret == 0uLL) ret = win_clip_read_hglobal(RegisterClipboardFormatW(L"image/jpeg"), out, cap);
    } else if (strcmp(mime_str, "image/gif") == 0 || strcmp(mime_str, "gif") == 0) {
        ret = win_clip_read_hglobal(RegisterClipboardFormatW(L"image/gif"), out, cap);
    } else if (strcmp(mime_str, "image/bmp") == 0 || strcmp(mime_str, "bmp") == 0) {
        HANDLE h = GetClipboardData(CF_DIB);
        if (h) {
            SIZE_T dib_sz = GlobalSize(h);
            if (dib_sz >= sizeof(BITMAPINFOHEADER) && dib_sz <= WIN_CLIP_MIME_MAX - 14u) {
                const uint8_t *dib = (const uint8_t *)GlobalLock(h);
                if (dib) {
                    BITMAPINFOHEADER bih;
                    memcpy(&bih, dib, sizeof(bih));
                    uint32_t hdr_sz = bih.biSize;
                    if (hdr_sz >= sizeof(BITMAPINFOHEADER) && hdr_sz <= dib_sz) {
                        uint32_t colors = bih.biClrUsed;
                        if (colors == 0u && bih.biBitCount <= 8u && bih.biBitCount > 0u) colors = 1u << bih.biBitCount;
                        uint32_t mask_bytes = (bih.biCompression == BI_BITFIELDS && hdr_sz == sizeof(BITMAPINFOHEADER)) ? 12u : 0u;
                        uint64_t off = 14uLL + (uint64_t)hdr_sz + (uint64_t)colors * 4uLL + (uint64_t)mask_bytes;
                        uint64_t total = 14uLL + (uint64_t)dib_sz;
                        if (off <= total && total <= (uint64_t)WIN_CLIP_MIME_MAX) {
                            if (!out || cap == 0uLL) {
                                ret = total;
                            } else if (total <= cap) {
                                uint8_t bfh[14] = { 0 };
                                bfh[0] = (uint8_t)'B'; bfh[1] = (uint8_t)'M';
                                uint32_t fsz = (uint32_t)total;
                                uint32_t doff = (uint32_t)off;
                                memcpy(bfh + 2, &fsz, 4u);
                                memcpy(bfh + 10, &doff, 4u);
                                memcpy(out, bfh, 14u);
                                memcpy(out + 14u, dib, (size_t)dib_sz);
                                ret = total;
                            }
                        }
                    }
                    GlobalUnlock(h);
                }
            }
        }
    } else if (strcmp(mime_str, "text/rtf") == 0 || strcmp(mime_str, "application/rtf") == 0) {
        ret = win_clip_read_hglobal(RegisterClipboardFormatW(L"Rich Text Format"), out, cap);
    } else if (strcmp(mime_str, "text/plain;charset=utf-8") == 0 || strcmp(mime_str, "text/plain") == 0) {
        HANDLE h = GetClipboardData(CF_UNICODETEXT);
        if (h) {
            SIZE_T bytes_sz = GlobalSize(h);
            const WCHAR *ws = (const WCHAR *)GlobalLock(h);
            if (ws && bytes_sz >= sizeof(WCHAR)) {
                size_t max_w = (size_t)(bytes_sz / sizeof(WCHAR));
                size_t wlen = 0u;
                while (wlen < max_w && ws[wlen] != L'\0') wlen++;
                if (wlen > 0u && wlen <= (size_t)INT32_MAX) {
                    int u8len = WideCharToMultiByte(CP_UTF8, 0u, ws, (int)wlen, NULL, 0, NULL, NULL);
                    if (u8len > 0 && (size_t)u8len <= WIN_CLIP_MIME_MAX) {
                        if (!out || cap == 0uLL) {
                            ret = (uint64_t)u8len;
                        } else if ((uint64_t)u8len <= cap) {
                            int written = WideCharToMultiByte(CP_UTF8, 0u, ws, (int)wlen, (char *)out, u8len, NULL, NULL);
                            if (written == u8len) {
                                if ((uint64_t)written < cap) out[written] = 0u;
                                ret = (uint64_t)written;
                            }
                        }
                    }
                }
                GlobalUnlock(h);
            } else if (ws) {
                GlobalUnlock(h);
            }
        }
    }
    CloseClipboard();
    return ret;
}
