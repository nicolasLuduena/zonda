// Windows module-relative Mozilla CA bundle loader for `zonda.https_client`.
//
// On freshly installed Windows 11 machines before Windows Automatic Root Certificates Update
// populates the local `ROOT` registry store, LibreSSL's `CURLSSLOPT_NATIVE_CA` snapshot loader
// only reads already-cached roots and fails on valid public hosts such as `nodejs.org`.
//
// Combining a staged `curl-ca-bundle.crt` (located strictly beside the running executable or the
// already-loaded `libcurl` DLL — never CWD and never environment variables — with symlink/reparse
// point rejection and Unicode `CreateFileW` + `CURLOPT_CAINFO_BLOB`) alongside
// `CURLSSLOPT_NATIVE_CA` trusts both Mozilla public roots on first boot and custom enterprise/OS
// roots in the Windows certificate store.
//
// Callers passing `TlsConfig.with_custom_ca_pem(pem)` NEVER invoke this loader and remain
// strictly isolated (`CURLOPT_SSL_OPTIONS = 0`, `CAINFO = NULL`, `CAPATH = NULL`).
#ifndef ZONDA_HTTPS_WIN_CA_H
#define ZONDA_HTTPS_WIN_CA_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#define ZONDA_WIN_CA_BUNDLE_MAX_BYTES (4U * 1024U * 1024U)
#define ZONDA_WIN_CA_BUNDLE_FILENAME "curl-ca-bundle.crt"

static inline bool zonda_pem_bundle_looks_valid(const uint8_t *data, size_t len) {
    static const char k_begin[] = "-----BEGIN CERTIFICATE-----";
    static const char k_end[] = "-----END CERTIFICATE-----";
    const size_t begin_len = sizeof(k_begin) - 1;
    const size_t end_len = sizeof(k_end) - 1;
    if (!data || len < begin_len + end_len || len > ZONDA_WIN_CA_BUNDLE_MAX_BYTES) {
        return false;
    }
    if (memchr(data, '\0', len) != NULL) {
        return false;
    }
    size_t begin_pos = len;
    for (size_t i = 0; i + begin_len <= len; i++) {
        if (data[i] == '-' && memcmp(data + i, k_begin, begin_len) == 0) {
            begin_pos = i;
            break;
        }
    }
    if (begin_pos == len) {
        return false;
    }
    for (size_t i = begin_pos + begin_len; i + end_len <= len; i++) {
        if (data[i] == '-' && memcmp(data + i, k_end, end_len) == 0) {
            return true;
        }
    }
    return false;
}

#if defined(_WIN32)
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#include <curl/curl.h>

#define ZONDA_WIN_CA_PATH_CAP 32768U

static bool zonda_win_sibling_bundle_path_w(
    const wchar_t *module_path,
    wchar_t *out_path,
    size_t out_cap
) {
    static const wchar_t k_bundle_w[] = L"curl-ca-bundle.crt";
    const size_t name_len = (sizeof(k_bundle_w) / sizeof(wchar_t)) - 1;
    if (!module_path || !out_path || out_cap == 0) return false;
    size_t mod_len = wcslen(module_path);
    size_t sep = mod_len;
    for (size_t i = mod_len; i > 0; i--) {
        if (module_path[i - 1] == L'\\' || module_path[i - 1] == L'/') {
            sep = i;
            break;
        }
    }
    if (sep == mod_len || sep == 0) return false;
    if (sep + name_len + 1 > out_cap) return false;
    memcpy(out_path, module_path, sep * sizeof(wchar_t));
    memcpy(out_path + sep, k_bundle_w, (name_len + 1) * sizeof(wchar_t));
    return true;
}

static bool zonda_win_read_ca_bundle_file_w(
    const wchar_t *path,
    uint8_t **out_buf,
    size_t *out_len,
    bool *out_existed
) {
    *out_buf = NULL;
    *out_len = 0;
    if (out_existed) *out_existed = false;

    HANDLE h = CreateFileW(
        path,
        GENERIC_READ,
        FILE_SHARE_READ,
        NULL,
        OPEN_EXISTING,
        FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
        NULL
    );
    if (h == INVALID_HANDLE_VALUE) {
        DWORD err = GetLastError();
        if (out_existed && err != ERROR_FILE_NOT_FOUND && err != ERROR_PATH_NOT_FOUND) {
            *out_existed = true;
        }
        return false;
    }
    if (out_existed) *out_existed = true;

    if (GetFileType(h) != FILE_TYPE_DISK) {
        CloseHandle(h);
        return false;
    }
    BY_HANDLE_FILE_INFORMATION fi;
    if (!GetFileInformationByHandle(h, &fi)) {
        CloseHandle(h);
        return false;
    }
    const DWORD bad_attrs = FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DEVICE;
    if ((fi.dwFileAttributes & bad_attrs) != 0) {
        CloseHandle(h);
        return false;
    }
    uint64_t fsize = ((uint64_t)fi.nFileSizeHigh << 32) | (uint64_t)fi.nFileSizeLow;
    if (fsize == 0 || fsize > ZONDA_WIN_CA_BUNDLE_MAX_BYTES) {
        CloseHandle(h);
        return false;
    }

    uint8_t *buf = malloc((size_t)fsize);
    if (!buf) {
        CloseHandle(h);
        return false;
    }
    size_t total = 0;
    while (total < (size_t)fsize) {
        DWORD chunk = (DWORD)(((size_t)fsize - total) > 65536U ? 65536U : ((size_t)fsize - total));
        DWORD got = 0;
        if (!ReadFile(h, buf + total, chunk, &got, NULL)) {
            free(buf);
            CloseHandle(h);
            return false;
        }
        if (got == 0) break;
        total += (size_t)got;
    }
    // Reject truncated or concurrently growing files.
    uint8_t extra = 0;
    DWORD extra_got = 0;
    bool extra_ok = ReadFile(h, &extra, 1, &extra_got, NULL) != 0;
    CloseHandle(h);
    if (!extra_ok || extra_got != 0 || total != (size_t)fsize) {
        free(buf);
        return false;
    }
    if (!zonda_pem_bundle_looks_valid(buf, total)) {
        free(buf);
        return false;
    }
    *out_buf = buf;
    *out_len = total;
    return true;
}

static INIT_ONCE g_win_ca_bundle_once = INIT_ONCE_STATIC_INIT;
static uint8_t *g_win_ca_bundle_ptr = NULL;
static size_t g_win_ca_bundle_len = 0;

static BOOL CALLBACK zonda_win_init_ca_bundle_once(PINIT_ONCE once, PVOID param, PVOID *ctx) {
    (void)once;
    (void)param;
    (void)ctx;
    wchar_t *mod_path = calloc(ZONDA_WIN_CA_PATH_CAP, sizeof(wchar_t));
    wchar_t *cand_path = calloc(ZONDA_WIN_CA_PATH_CAP, sizeof(wchar_t));
    if (!mod_path || !cand_path) {
        free(mod_path);
        free(cand_path);
        return TRUE;
    }

    // 1. Check beside the running executable (installed bundle / portable zip / out/).
    bool exe_candidate_existed = false;
    DWORD exe_len = GetModuleFileNameW(NULL, mod_path, ZONDA_WIN_CA_PATH_CAP);
    if (exe_len > 0 && exe_len < ZONDA_WIN_CA_PATH_CAP &&
        zonda_win_sibling_bundle_path_w(mod_path, cand_path, ZONDA_WIN_CA_PATH_CAP)) {
        uint8_t *buf = NULL;
        size_t len = 0;
        if (zonda_win_read_ca_bundle_file_w(cand_path, &buf, &len, &exe_candidate_existed)) {
            g_win_ca_bundle_ptr = buf;
            g_win_ca_bundle_len = len;
            free(mod_path);
            free(cand_path);
            return TRUE;
        }
    }

    // 2. If absent beside the executable (e.g., `blood test` running from %TEMP%), check beside
    //    the already-loaded `libcurl` DLL without loading any new module or consulting CWD/env.
    if (!exe_candidate_existed) {
        HMODULE curl_mod = GetModuleHandleW(L"libcurl-x64.dll");
        if (!curl_mod) curl_mod = GetModuleHandleW(L"libcurl.dll");
        if (curl_mod) {
            DWORD dll_len = GetModuleFileNameW(curl_mod, mod_path, ZONDA_WIN_CA_PATH_CAP);
            if (dll_len > 0 && dll_len < ZONDA_WIN_CA_PATH_CAP &&
                zonda_win_sibling_bundle_path_w(mod_path, cand_path, ZONDA_WIN_CA_PATH_CAP)) {
                uint8_t *buf = NULL;
                size_t len = 0;
                bool ignored = false;
                if (zonda_win_read_ca_bundle_file_w(cand_path, &buf, &len, &ignored)) {
                    g_win_ca_bundle_ptr = buf;
                    g_win_ca_bundle_len = len;
                }
            }
        }
    }

    free(mod_path);
    free(cand_path);
    return TRUE;
}

static bool zonda_win_get_bundled_ca_pem(const uint8_t **out_ptr, size_t *out_len) {
    (void)InitOnceExecuteOnce(&g_win_ca_bundle_once, zonda_win_init_ca_bundle_once, NULL, NULL);
    if (!g_win_ca_bundle_ptr || g_win_ca_bundle_len == 0) {
        *out_ptr = NULL;
        *out_len = 0;
        return false;
    }
    *out_ptr = g_win_ca_bundle_ptr;
    *out_len = g_win_ca_bundle_len;
    return true;
}

static CURLcode zonda_win_configure_system_ca(
    CURL *easy,
    long ssl_options,
    bool *out_loaded_bundle
) {
    if (out_loaded_bundle) *out_loaded_bundle = false;
    CURLcode sc = curl_easy_setopt(easy, CURLOPT_CAINFO, NULL);
    if (sc != CURLE_OK) return sc;
    sc = curl_easy_setopt(easy, CURLOPT_CAPATH, NULL);
    if (sc != CURLE_OK) return sc;

    const uint8_t *pem_ptr = NULL;
    size_t pem_len = 0;
    if (zonda_win_get_bundled_ca_pem(&pem_ptr, &pem_len)) {
        struct curl_blob blob = {
            .data = (void *)pem_ptr,
            .len = pem_len,
            .flags = CURL_BLOB_COPY,
        };
        sc = curl_easy_setopt(easy, CURLOPT_CAINFO_BLOB, &blob);
        if (sc != CURLE_OK) return sc;
        if (out_loaded_bundle) *out_loaded_bundle = true;
    }
    if (ssl_options != 0L) {
        sc = curl_easy_setopt(easy, CURLOPT_SSL_OPTIONS, ssl_options);
        if (sc != CURLE_OK) return sc;
    }
    return CURLE_OK;
}
#endif

#endif // ZONDA_HTTPS_WIN_CA_H
