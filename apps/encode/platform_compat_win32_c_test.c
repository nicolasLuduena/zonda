// Standalone C23 regression test exercising the Win32 `zonda_realpath_utf8_win32` implementation
// in `apps/platform_compat.h` via minimal Win32 API stubs (compile with -fsanitize=address,undefined).
#define _GNU_SOURCE
#include <errno.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <wchar.h>

typedef void *HANDLE;
typedef uint32_t DWORD;

#define INVALID_HANDLE_VALUE ((HANDLE)(intptr_t)-1)
#define FILE_SHARE_READ 1u
#define FILE_SHARE_WRITE 2u
#define FILE_SHARE_DELETE 4u
#define OPEN_EXISTING 3u
#define FILE_FLAG_BACKUP_SEMANTICS 0x02000000u
#define FILE_NAME_NORMALIZED 0u
#define VOLUME_NAME_DOS 0u
#define ERROR_FILE_NOT_FOUND 2u
#define ERROR_ACCESS_DENIED 5u

static DWORD g_first_need = 0;
static DWORD g_second_got = 0;
static DWORD g_last_error = 0;
static const wchar_t *g_second_fill = NULL;
static int g_call_index = 0;
static int g_close_count = 0;
static int g_get_last_error_calls = 0;

static HANDLE CreateFileW(
    const wchar_t *name, DWORD access, DWORD share, void *sa,
    DWORD disp, DWORD flags, HANDLE tmpl
) {
    (void)name; (void)access; (void)share; (void)sa; (void)disp; (void)flags; (void)tmpl;
    g_call_index = 0;
    return (HANDLE)(intptr_t)0x1234;
}

static DWORD GetFinalPathNameByHandleW(HANDLE h, wchar_t *buf, DWORD cap, DWORD flags) {
    (void)h; (void)flags;
    g_call_index++;
    if (g_call_index == 1) {
        return g_first_need;
    }
    if (g_second_fill && buf && cap > 0 && g_second_got <= cap - 1) {
        wcsncpy(buf, g_second_fill, cap - 1);
        buf[cap - 1] = L'\0';
    }
    return g_second_got;
}

static DWORD GetLastError(void) {
    g_get_last_error_calls++;
    return g_last_error;
}

static int CloseHandle(HANDLE h) {
    (void)h;
    g_close_count++;
    return 1;
}

static int zonda_win32_err_to_errno(DWORD err) {
    if (err == ERROR_FILE_NOT_FOUND) return ENOENT;
    if (err == ERROR_ACCESS_DENIED) return EACCES;
    return EIO;
}

static wchar_t *zonda_utf8_to_wide(const char *s) {
    size_t n = strlen(s);
    wchar_t *w = (wchar_t *)malloc((n + 1) * sizeof(wchar_t));
    if (!w) return NULL;
    for (size_t i = 0; i <= n; i++) w[i] = (wchar_t)(unsigned char)s[i];
    return w;
}

static char *zonda_wide_to_utf8(const wchar_t *w) {
    size_t n = wcslen(w);
    char *s = (char *)malloc(n + 1);
    if (!s) return NULL;
    for (size_t i = 0; i <= n; i++) s[i] = (char)w[i];
    return s;
}

#define ZONDA_TEST_WIN32_REALPATH 1
#include "../platform_compat.h"

#define CHECK(cond) do { \
    if (!(cond)) { \
        fprintf(stderr, "FAIL %s:%d: %s\n", __FILE__, __LINE__, #cond); \
        return 1; \
    } \
} while (0)

int main(void) {
    // 1. Path grew between calls (got > need) with stale thread-local ERROR_FILE_NOT_FOUND:
    //    must NOT read uninitialized wout, must NOT consult GetLastError(), must return ERANGE (not ENOENT).
    g_first_need = 10;
    g_second_got = 42;
    g_second_fill = NULL;
    g_last_error = ERROR_FILE_NOT_FOUND;
    g_close_count = 0;
    g_get_last_error_calls = 0;
    errno = 0;
    char *res = zonda_realpath_utf8_win32("C:\\proj\\out");
    CHECK(res == NULL);
    CHECK(errno == ERANGE);
    CHECK(g_close_count == 1);
    CHECK(g_get_last_error_calls == 0);

    // 2. Path grew between calls (got > need) with GetLastError() == 0 -> ERANGE.
    g_first_need = 10;
    g_second_got = 11;
    g_second_fill = NULL;
    g_last_error = 0;
    g_close_count = 0;
    errno = 0;
    res = zonda_realpath_utf8_win32("C:\\proj\\out");
    CHECK(res == NULL);
    CHECK(errno == ERANGE);
    CHECK(g_close_count == 1);

    // 3. Second call failed (got == 0) with ERROR_ACCESS_DENIED -> EACCES.
    g_first_need = 10;
    g_second_got = 0;
    g_second_fill = NULL;
    g_last_error = ERROR_ACCESS_DENIED;
    g_close_count = 0;
    g_get_last_error_calls = 0;
    errno = 0;
    res = zonda_realpath_utf8_win32("C:\\proj\\out");
    CHECK(res == NULL);
    CHECK(errno == EACCES);
    CHECK(g_close_count == 1);
    CHECK(g_get_last_error_calls == 1);

    // 4. Second call failed (got == 0) with GetLastError() == 0 -> EIO fallback.
    g_first_need = 10;
    g_second_got = 0;
    g_second_fill = NULL;
    g_last_error = 0;
    errno = 0;
    res = zonda_realpath_utf8_win32("C:\\proj\\out");
    CHECK(res == NULL);
    CHECK(errno == EIO);

    // 5. Normal DOS extended path strips \\?\.
    const wchar_t *dos_path = L"\\\\?\\C:\\proj\\out";
    g_first_need = (DWORD)wcslen(dos_path);
    g_second_got = (DWORD)wcslen(dos_path);
    g_second_fill = dos_path;
    res = zonda_realpath_utf8_win32("C:\\proj\\out");
    CHECK(res != NULL);
    CHECK(strcmp(res, "C:\\proj\\out") == 0);
    free(res);

    // 6. Normal UNC extended path converts \\?\UNC\srv\share to \\srv\share.
    const wchar_t *unc_path = L"\\\\?\\UNC\\srv\\share\\out";
    g_first_need = (DWORD)wcslen(unc_path);
    g_second_got = (DWORD)wcslen(unc_path);
    g_second_fill = unc_path;
    res = zonda_realpath_utf8_win32("\\\\srv\\share\\out");
    CHECK(res != NULL);
    CHECK(strcmp(res, "\\\\srv\\share\\out") == 0);
    free(res);

    printf("platform_compat_win32_c_test: PASS\n");
    return 0;
}
