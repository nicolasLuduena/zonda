// C23 FFmpeg glue and path-safe staging for `encode`, ported from
// `crates/zonda-media/src/encode.rs` and `crates/zonda-doc/src/{media,paths}.rs`.
#pragma STDC FP_CONTRACT OFF

#include "../platform_compat.h"
#include "../media_open/ffmpeg_once.h"

#include <ctype.h>
#include <errno.h>
#include <limits.h>
#include <math.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include <libavcodec/avcodec.h>
#include <libavformat/avformat.h>
#include <libavutil/channel_layout.h>
#include <libavutil/dict.h>
#include <libavutil/error.h>
#include <libavutil/frame.h>
#include <libavutil/log.h>
#include <libavutil/pixfmt.h>
#include <libavutil/rational.h>
#include <libavutil/samplefmt.h>

// Status codes returned to Blood.
enum EncodeStatus {
    ENCODE_OK = 0,
    ENCODE_ERR_ENCODE_FAILED = 1,
    ENCODE_ERR_PATH_TRAVERSAL = 2,
    ENCODE_ERR_NOT_A_DIRECTORY = 3,
    ENCODE_ERR_IO = 4,
    ENCODE_ERR_IO_EXISTS = 5,
};

static atomic_uint_fast64_t g_export_temp_counter = 0;

static void set_err(char *buf, size_t cap, const char *msg) {
    if (!buf || cap == 0) return;
    if (!msg) {
        buf[0] = '\0';
        return;
    }
    snprintf(buf, cap, "%s", msg);
}

static void format_av_err(int errnum, char *out, size_t cap) {
    if (av_strerror(errnum, out, cap) != 0) {
        snprintf(out, cap, "FFmpeg error %d", errnum);
    }
}

static void ensure_ffmpeg_init(void) {
    zonda_ffmpeg_quiet_once();
}

static int validate_encode_dims(uint32_t width, uint32_t height, char *err_buf, size_t err_cap) {
    if (width < 2u || height < 2u || width > 16384u || height > 16384u ||
        (width & 1u) != 0u || (height & 1u) != 0u) {
        set_err(err_buf, err_cap, "invalid video dimensions: must be even and in [2, 16384]");
        return ENCODE_ERR_ENCODE_FAILED;
    }
    return ENCODE_OK;
}

static char *dup_slice(const uint8_t *ptr, size_t len) {
    char *s = malloc(len + 1);
    if (!s) return NULL;
    if (len > 0 && ptr) memcpy(s, ptr, len);
    s[len] = '\0';
    return s;
}

// Matches `zonda_doc::validate_no_traversal`: rejects empty, NUL, and `..` segments.
static bool has_forbidden_path_bytes_or_parent(const uint8_t *bytes, size_t len) {
    if (!bytes || len == 0) return true;
    size_t seg_start = 0;
    for (size_t i = 0; i <= len; i++) {
        if (i < len && bytes[i] == '\0') return true;
        bool is_sep = (i == len) || bytes[i] == '/' || bytes[i] == '\\';
        if (is_sep) {
            size_t seg_len = i - seg_start;
            if (seg_len == 2 && bytes[seg_start] == '.' && bytes[seg_start + 1] == '.') {
                return true;
            }
            seg_start = i + 1;
        }
    }
    return false;
}

typedef struct {
    char **items;
    size_t count;
} SegList;

static void seglist_free(SegList *list) {
    if (!list) return;
    for (size_t i = 0; i < list->count; i++) free(list->items[i]);
    free(list->items);
    list->items = NULL;
    list->count = 0;
}

static bool seg_is_whitespace_only(const char *s, size_t len) {
    for (size_t i = 0; i < len; i++) {
        if (!isspace((unsigned char)s[i])) return false;
    }
    return true;
}

// Matches `zonda_doc::media::validate_export_relative_segments`.
static int parse_export_relative_segments(
    const uint8_t *rel, size_t len, SegList *out, char *err_buf, size_t err_cap
) {
    out->items = NULL;
    out->count = 0;
    if (!rel || len == 0) {
        set_err(err_buf, err_cap, "");
        return ENCODE_ERR_PATH_TRAVERSAL;
    }
    for (size_t i = 0; i < len; i++) {
        if (rel[i] == '\0' || rel[i] == '\\') {
            set_err(err_buf, err_cap, "invalid export relative path");
            return ENCODE_ERR_PATH_TRAVERSAL;
        }
    }
    if (zonda_is_abs_path((const char *)rel, len)) {
        set_err(err_buf, err_cap, "absolute export path rejected");
        return ENCODE_ERR_PATH_TRAVERSAL;
    }

    size_t cap = 8;
    out->items = calloc(cap, sizeof(char *));
    if (!out->items) {
        set_err(err_buf, err_cap, "out of memory");
        return ENCODE_ERR_ENCODE_FAILED;
    }

    size_t i = 0;
    while (i < len) {
        while (i < len && rel[i] == '/') i++;
        if (i >= len) break;
        size_t start = i;
        while (i < len && rel[i] != '/') i++;
        size_t slen = i - start;
        const char *seg = (const char *)(rel + start);
        if ((slen == 1 && seg[0] == '.') || (slen == 2 && seg[0] == '.' && seg[1] == '.')) {
            seglist_free(out);
            set_err(err_buf, err_cap, "relative traversal segment rejected");
            return ENCODE_ERR_PATH_TRAVERSAL;
        }
        if (seg_is_whitespace_only(seg, slen)) {
            seglist_free(out);
            set_err(err_buf, err_cap, "whitespace-only export path segment rejected");
            return ENCODE_ERR_PATH_TRAVERSAL;
        }
        if (out->count == cap) {
            cap *= 2;
            char **next = realloc(out->items, cap * sizeof(char *));
            if (!next) {
                seglist_free(out);
                set_err(err_buf, err_cap, "out of memory");
                return ENCODE_ERR_ENCODE_FAILED;
            }
            out->items = next;
        }
        out->items[out->count] = dup_slice(rel + start, slen);
        if (!out->items[out->count]) {
            seglist_free(out);
            set_err(err_buf, err_cap, "out of memory");
            return ENCODE_ERR_ENCODE_FAILED;
        }
        out->count++;
    }

    if (out->count == 0) {
        seglist_free(out);
        set_err(err_buf, err_cap, "empty export relative path");
        return ENCODE_ERR_PATH_TRAVERSAL;
    }
    return ENCODE_OK;
}

// Verifies an existing child inside `root_canonical` does not escape via symlinks.
// Sets `*out_existing` to canonical path if it exists, or NULL if ENOENT.
static int verify_existing_child_within_root(
    const char *root_canonical,
    const char *child_name,
    char **out_existing,
    char *err_buf,
    size_t err_cap,
    int32_t *out_errno
) {
    *out_existing = NULL;
    char *candidate = zonda_path_join2(root_canonical, child_name);
    if (!candidate) {
        set_err(err_buf, err_cap, "out of memory");
        return ENCODE_ERR_ENCODE_FAILED;
    }
    zonda_file_id st;
    if (zonda_lstat_utf8(candidate, &st) != 0) {
        int e = errno;
        if (e == ENOENT) {
            free(candidate);
            return ENCODE_OK;
        }
        *out_errno = e;
        set_err(err_buf, err_cap, candidate);
        free(candidate);
        return ENCODE_ERR_IO;
    }
    char *resolved = zonda_realpath_utf8(candidate);
    if (!resolved) {
        int e = errno;
        if (e == ENOENT) {
            // Dangling symlink -> PathTraversal (matching Rust).
            set_err(err_buf, err_cap, candidate);
            free(candidate);
            return ENCODE_ERR_PATH_TRAVERSAL;
        }
        *out_errno = e;
        set_err(err_buf, err_cap, candidate);
        free(candidate);
        return ENCODE_ERR_IO;
    }
    if (!zonda_path_is_within(resolved, root_canonical)) {
        set_err(err_buf, err_cap, candidate);
        free(resolved);
        free(candidate);
        return ENCODE_ERR_PATH_TRAVERSAL;
    }
    free(candidate);
    *out_existing = resolved;
    return ENCODE_OK;
}

// Matches `zonda_doc::media::resolve_segments_within_root`.
static int resolve_segments_within_root(
    const char *root_dir,
    const SegList *segs,
    const char *original_rel,
    char **out_final,
    char *err_buf,
    size_t err_cap,
    int32_t *out_errno
) {
    *out_final = NULL;
    zonda_file_id root_st;
    bool missing_ancestor = (zonda_lstat_utf8(root_dir, &root_st) != 0);
    char *current = zonda_strdup(root_dir);
    if (!current) {
        set_err(err_buf, err_cap, "out of memory");
        return ENCODE_ERR_ENCODE_FAILED;
    }

    size_t last_idx = segs->count - 1;
    for (size_t idx = 0; idx < segs->count; idx++) {
        const char *seg = segs->items[idx];
        if (missing_ancestor) {
            char *next = zonda_path_join2(current, seg);
            free(current);
            if (!next) {
                set_err(err_buf, err_cap, "out of memory");
                return ENCODE_ERR_ENCODE_FAILED;
            }
            current = next;
            continue;
        }

        // Reject symlinked final target or intermediate symlink escaping root.
        char *existing = NULL;
        int rc = verify_existing_child_within_root(current, seg, &existing, err_buf, err_cap, out_errno);
        if (rc != ENCODE_OK) {
            free(current);
            return rc;
        }
        if (existing) {
            if (!zonda_path_is_within(existing, root_dir)) {
                set_err(err_buf, err_cap, original_rel);
                free(existing);
                free(current);
                return ENCODE_ERR_PATH_TRAVERSAL;
            }
            if (idx < last_idx) {
                zonda_file_id est;
                if (zonda_stat_utf8(existing, &est) != 0 || !est.is_dir) {
                    set_err(err_buf, err_cap, existing);
                    free(existing);
                    free(current);
                    return ENCODE_ERR_NOT_A_DIRECTORY;
                }
            } else {
                // Keep un-resolved child path so `reject_existing_directory` sees symlinks at the final name!
                char *direct = zonda_path_join2(current, seg);
                free(existing);
                free(current);
                if (!direct) {
                    set_err(err_buf, err_cap, "out of memory");
                    return ENCODE_ERR_ENCODE_FAILED;
                }
                current = direct;
                continue;
            }
            free(current);
            current = existing;
        } else {
            missing_ancestor = true;
            char *next = zonda_path_join2(current, seg);
            free(current);
            if (!next) {
                set_err(err_buf, err_cap, "out of memory");
                return ENCODE_ERR_ENCODE_FAILED;
            }
            current = next;
        }
    }

    *out_final = current;
    return ENCODE_OK;
}

// Matches `reject_existing_directory` / `verify_final_target_not_symlink_or_dir`.
static int reject_symlink_or_dir(const char *path, char *err_buf, size_t err_cap, int32_t *out_errno) {
    zonda_file_id st;
    if (zonda_lstat_utf8(path, &st) != 0) {
        int e = errno;
        if (e == ENOENT) return ENCODE_OK;
        *out_errno = e;
        set_err(err_buf, err_cap, path);
        return ENCODE_ERR_IO;
    }
    if (st.is_symlink) {
        set_err(err_buf, err_cap, path);
        return ENCODE_ERR_PATH_TRAVERSAL;
    }
    if (st.is_dir) {
        char msg[512];
        snprintf(msg, sizeof(msg), "export destination %s is a directory", path);
        set_err(err_buf, err_cap, msg);
        return ENCODE_ERR_ENCODE_FAILED;
    }
    return ENCODE_OK;
}

// Matches `zonda_doc::media::resolve_nonexistent_dir_anchor`.
static int resolve_nonexistent_dir_anchor(
    const char *target_dir, char **out_anchored, char *err_buf, size_t err_cap, int32_t *out_errno
) {
    *out_anchored = NULL;
    char *cursor = zonda_strdup(target_dir);
    if (!cursor) {
        set_err(err_buf, err_cap, "out of memory");
        return ENCODE_ERR_ENCODE_FAILED;
    }

    SegList tail = {0};
    size_t tail_cap = 8;
    tail.items = calloc(tail_cap, sizeof(char *));
    if (!tail.items) {
        free(cursor);
        set_err(err_buf, err_cap, "out of memory");
        return ENCODE_ERR_ENCODE_FAILED;
    }

    for (;;) {
        zonda_file_id st;
        if (zonda_lstat_utf8(cursor, &st) == 0) {
            char *canonical = zonda_realpath_utf8(cursor);
            if (!canonical) {
                int e = errno;
                free(cursor);
                seglist_free(&tail);
                if (e == ENOENT) {
                    set_err(err_buf, err_cap, target_dir);
                    return ENCODE_ERR_PATH_TRAVERSAL;
                }
                *out_errno = e;
                set_err(err_buf, err_cap, target_dir);
                return ENCODE_ERR_IO;
            }
            zonda_file_id cst;
            if (zonda_stat_utf8(canonical, &cst) != 0 || !cst.is_dir) {
                set_err(err_buf, err_cap, canonical);
                free(canonical);
                free(cursor);
                seglist_free(&tail);
                return ENCODE_ERR_NOT_A_DIRECTORY;
            }
            char *anchored = canonical;
            for (size_t i = tail.count; i > 0; i--) {
                char *next = zonda_path_join2(anchored, tail.items[i - 1]);
                free(anchored);
                if (!next) {
                    free(cursor);
                    seglist_free(&tail);
                    set_err(err_buf, err_cap, "out of memory");
                    return ENCODE_ERR_ENCODE_FAILED;
                }
                anchored = next;
            }
            free(cursor);
            seglist_free(&tail);
            *out_anchored = anchored;
            return ENCODE_OK;
        }
        int e = errno;
        if (e != ENOENT) {
            *out_errno = e;
            set_err(err_buf, err_cap, cursor);
            free(cursor);
            seglist_free(&tail);
            return ENCODE_ERR_IO;
        }

        // Pop last component.
        size_t len = strlen(cursor);
        size_t rlen = zonda_path_root_len(cursor);
        while (len > rlen && zonda_is_sep(cursor[len - 1])) {
            cursor[--len] = '\0';
        }
        if (len == 0 || len <= rlen) {
            free(cursor);
            seglist_free(&tail);
            set_err(err_buf, err_cap, target_dir);
            return ENCODE_ERR_PATH_TRAVERSAL;
        }
        const char *slash = zonda_last_sep(cursor, len);
        const char *name = slash ? (slash + 1) : cursor;
        if (name[0] == '\0') {
            free(cursor);
            seglist_free(&tail);
            set_err(err_buf, err_cap, target_dir);
            return ENCODE_ERR_PATH_TRAVERSAL;
        }
        if (tail.count == tail_cap) {
            tail_cap *= 2;
            char **next = realloc(tail.items, tail_cap * sizeof(char *));
            if (!next) {
                free(cursor);
                seglist_free(&tail);
                set_err(err_buf, err_cap, "out of memory");
                return ENCODE_ERR_ENCODE_FAILED;
            }
            tail.items = next;
        }
        tail.items[tail.count++] = zonda_strdup(name);
        if (!slash) {
            free(cursor);
            cursor = zonda_strdup(".");
        } else {
            size_t idx = (size_t)(slash - cursor);
            if (idx < rlen) {
                cursor[rlen] = '\0';
            } else if (idx == 0) {
                cursor[1] = '\0';
            } else {
                cursor[idx] = '\0';
            }
        }
        if (!cursor) {
            seglist_free(&tail);
            set_err(err_buf, err_cap, "out of memory");
            return ENCODE_ERR_ENCODE_FAILED;
        }
    }
}

static int mkdir_p(const char *dir, char *err_buf, size_t err_cap, int32_t *out_errno) {
    char *copy = zonda_strdup(dir);
    if (!copy) {
        set_err(err_buf, err_cap, "out of memory");
        return ENCODE_ERR_ENCODE_FAILED;
    }
    size_t len = strlen(copy);
    size_t rlen = zonda_path_root_len(copy);
    while (len > rlen && zonda_is_sep(copy[len - 1])) copy[--len] = '\0';

    size_t start = rlen > 0 ? rlen : 1;
    for (size_t i = start; i < len; i++) {
        if (zonda_is_sep(copy[i])) {
            char saved = copy[i];
            copy[i] = '\0';
            if (zonda_mkdir_utf8(copy, 0755) != 0 && errno != EEXIST) {
                int e = errno;
                *out_errno = e;
                set_err(err_buf, err_cap, copy);
                free(copy);
                return ENCODE_ERR_IO;
            }
            copy[i] = saved;
        }
    }
    if (zonda_mkdir_utf8(copy, 0755) != 0 && errno != EEXIST) {
        int e = errno;
        *out_errno = e;
        set_err(err_buf, err_cap, copy);
        free(copy);
        return ENCODE_ERR_IO;
    }
    free(copy);
    return ENCODE_OK;
}

// Re-verifies parent directory remains under the expected root and no component
// under root was swapped to a symlink.
static int verify_export_parent_unchanged(
    bool is_project_root,
    const char *root_dir,
    const char *parent_dir,
    char *err_buf,
    size_t err_cap,
    int32_t *out_errno
) {
    char *canonical_parent = zonda_realpath_utf8(parent_dir);
    if (!canonical_parent) {
        int e = errno;
        if (e == ENOENT) {
            set_err(err_buf, err_cap, parent_dir);
            return ENCODE_ERR_PATH_TRAVERSAL;
        }
        *out_errno = e;
        set_err(err_buf, err_cap, parent_dir);
        return ENCODE_ERR_IO;
    }

    if (is_project_root) {
        char *expected_exports = zonda_path_join2(root_dir, "exports");
        if (!expected_exports) {
            free(canonical_parent);
            set_err(err_buf, err_cap, "out of memory");
            return ENCODE_ERR_ENCODE_FAILED;
        }
        zonda_file_id est;
        if (zonda_lstat_utf8(expected_exports, &est) != 0) {
            int e = errno;
            free(canonical_parent);
            if (e == ENOENT) {
                set_err(err_buf, err_cap, expected_exports);
                free(expected_exports);
                return ENCODE_ERR_PATH_TRAVERSAL;
            }
            *out_errno = e;
            set_err(err_buf, err_cap, expected_exports);
            free(expected_exports);
            return ENCODE_ERR_IO;
        }
        if (est.is_symlink) {
            set_err(err_buf, err_cap, expected_exports);
            free(expected_exports);
            free(canonical_parent);
            return ENCODE_ERR_PATH_TRAVERSAL;
        }
        char *canonical_exports = zonda_realpath_utf8(expected_exports);
        if (!canonical_exports) {
            int e = errno;
            *out_errno = e;
            set_err(err_buf, err_cap, expected_exports);
            free(expected_exports);
            free(canonical_parent);
            return ENCODE_ERR_IO;
        }
        bool ok = zonda_path_is_within(canonical_exports, root_dir) &&
                  zonda_path_is_within(canonical_parent, canonical_exports);
        free(expected_exports);
        free(canonical_exports);
        if (!ok) {
            set_err(err_buf, err_cap, parent_dir);
            free(canonical_parent);
            return ENCODE_ERR_PATH_TRAVERSAL;
        }
    } else {
        if (!zonda_path_is_within(canonical_parent, root_dir)) {
            set_err(err_buf, err_cap, parent_dir);
            free(canonical_parent);
            return ENCODE_ERR_PATH_TRAVERSAL;
        }
    }

    // Also check lstat on every component from `root_dir` down to `parent_dir`
    // so an intra-root symlink swap of a parent folder is refused too.
    if (zonda_path_is_within(parent_dir, root_dir)) {
        size_t rlen = strlen(root_dir);
        size_t rroot = zonda_path_root_len(root_dir);
        while (rlen > rroot && zonda_is_sep(root_dir[rlen - 1])) rlen--;
        const char *rel = parent_dir + rlen;
        char *walk = zonda_strdup(root_dir);
        if (!walk) {
            free(canonical_parent);
            set_err(err_buf, err_cap, "out of memory");
            return ENCODE_ERR_ENCODE_FAILED;
        }
        while (*rel != '\0' && zonda_is_sep(*rel)) rel++;
        while (*rel != '\0') {
            const char *next_slash = rel;
            while (*next_slash != '\0' && !zonda_is_sep(*next_slash)) next_slash++;
            size_t slen = (size_t)(next_slash - rel);
            char *seg = dup_slice((const uint8_t *)rel, slen);
            char *joined = seg ? zonda_path_join2(walk, seg) : NULL;
            free(seg);
            free(walk);
            if (!joined) {
                free(canonical_parent);
                set_err(err_buf, err_cap, "out of memory");
                return ENCODE_ERR_ENCODE_FAILED;
            }
            walk = joined;
            zonda_file_id wst;
            if (zonda_lstat_utf8(walk, &wst) != 0 || wst.is_symlink || !wst.is_dir) {
                set_err(err_buf, err_cap, walk);
                free(walk);
                free(canonical_parent);
                return ENCODE_ERR_PATH_TRAVERSAL;
            }
            rel = *next_slash ? next_slash + 1 : "";
            while (*rel != '\0' && zonda_is_sep(*rel)) rel++;
        }
        free(walk);
    }

    free(canonical_parent);
    return ENCODE_OK;
}

// Atomically creates a brand-new regular file using O_CREAT | O_EXCL | O_NOFOLLOW.
static int create_staged_temp_file_c(
    const char *temp_path, char *err_buf, size_t err_cap, int32_t *out_errno
) {
    zonda_fd_t fd = zonda_create_excl_nofollow(temp_path, false, 0600);
    if (!zonda_fd_valid(fd)) {
        int e = errno;
        *out_errno = e;
        set_err(err_buf, err_cap, temp_path);
        return (e == EEXIST) ? ENCODE_ERR_IO_EXISTS : ENCODE_ERR_IO;
    }
    zonda_close_fd(fd);

    zonda_file_id st;
    if (zonda_lstat_utf8(temp_path, &st) != 0) {
        int e = errno;
        *out_errno = e;
        set_err(err_buf, err_cap, temp_path);
        return ENCODE_ERR_IO;
    }
    if (st.is_symlink || !st.is_reg) {
        set_err(err_buf, err_cap, temp_path);
        return ENCODE_ERR_PATH_TRAVERSAL;
    }
    return ENCODE_OK;
}

int32_t encode_create_staged_temp_file_at(
    const uint8_t *path_ptr,
    size_t path_len,
    uint8_t *err_buf,
    size_t err_cap,
    int32_t *out_errno
) {
    *out_errno = 0;
    char *path = dup_slice(path_ptr, path_len);
    if (!path) {
        set_err((char *)err_buf, err_cap, "out of memory");
        return ENCODE_ERR_ENCODE_FAILED;
    }
    int rc = create_staged_temp_file_c(path, (char *)err_buf, err_cap, out_errno);
    free(path);
    return rc;
}

static int reserve_staged_temp_mp4(
    const char *parent_dir, char **out_temp_path, char *err_buf, size_t err_cap, int32_t *out_errno
) {
    *out_temp_path = NULL;
    uint32_t pid = zonda_getpid();
    for (int attempt = 0; attempt < 16; attempt++) {
        uint64_t seq = atomic_fetch_add_explicit(&g_export_temp_counter, 1, memory_order_relaxed);
        uint8_t rnd[16];
        if (zonda_random_bytes(rnd, sizeof(rnd)) != 0) {
            char msg[128];
            snprintf(msg, sizeof(msg), "failed to generate random export staging nonce: %s", strerror(errno));
            set_err(err_buf, err_cap, msg);
            return ENCODE_ERR_ENCODE_FAILED;
        }
        char hex[33];
        static const char digits[] = "0123456789abcdef";
        for (int i = 0; i < 16; i++) {
            hex[i * 2] = digits[rnd[i] >> 4];
            hex[i * 2 + 1] = digits[rnd[i] & 0x0f];
        }
        hex[32] = '\0';

        char name[128];
        snprintf(name, sizeof(name), ".zonda-export-%u-%llu-%s.tmp.mp4",
                 (unsigned)pid, (unsigned long long)seq, hex);
        char *candidate = zonda_path_join2(parent_dir, name);
        if (!candidate) {
            set_err(err_buf, err_cap, "out of memory");
            return ENCODE_ERR_ENCODE_FAILED;
        }
        int32_t local_errno = 0;
        int rc = create_staged_temp_file_c(candidate, err_buf, err_cap, &local_errno);
        if (rc == ENCODE_OK) {
            *out_temp_path = candidate;
            return ENCODE_OK;
        }
        free(candidate);
        if (rc == ENCODE_ERR_IO_EXISTS) {
            continue;
        }
        *out_errno = local_errno;
        return rc;
    }
    set_err(err_buf, err_cap, "failed to reserve unique staged MP4 temp file after retries");
    return ENCODE_ERR_ENCODE_FAILED;
}

// Soft-clipping limiter matching `crates/zonda-media/src/audio.rs::soft_clip_sample`.
static float soft_clip_sample(double sample) {
    if (!isfinite(sample)) return 0.0f;
    const double knee = 0.95;
    const double headroom = 1.0 - knee;
    double abs_s = fabs(sample);
    double limited;
    if (abs_s <= knee) {
        limited = sample;
    } else {
        double excess = (abs_s - knee) / headroom;
        double sign = (sample < 0.0) ? -1.0 : 1.0;
        limited = sign * (knee + headroom * tanh(excess));
    }
    float out = (float)limited;
    if (out < -1.0f) out = -1.0f;
    if (out > 1.0f) out = 1.0f;
    return out;
}

static inline void straight_rgba_to_rgb_over_black(
    uint8_t r, uint8_t g, uint8_t b, uint8_t a, float *or_, float *og, float *ob
) {
    float rf = (float)r / 255.0f;
    float gf = (float)g / 255.0f;
    float bf = (float)b / 255.0f;
    if (a == 255) {
        *or_ = rf;
        *og = gf;
        *ob = bf;
    } else {
        float af = (float)a / 255.0f;
        *or_ = rf * af;
        *og = gf * af;
        *ob = bf * af;
    }
}

typedef struct EncodeHandle {
    uint32_t width;
    uint32_t height;
    uint32_t fps_num;
    uint32_t fps_den;
    uint64_t total_frames;
    uint64_t frames_encoded;

    char *final_path;
    char *temp_path;
    char *temp_name;
    char *parent_dir;
    char *root_dir;
    zonda_fd_t parent_fd;
    uint64_t parent_dev;
    uint64_t parent_ino;
    bool is_project_root;
    bool finalized;
    bool mux_active;

    char encoder_name[64];
    char audio_encoder_name[64];
    bool has_audio;

    AVFormatContext *octx;
    AVCodecContext *vctx;
    int video_stream_idx;
    AVRational video_enc_tb;
    AVRational video_stream_tb;
    AVFrame *yuv_frame;
    AVPacket *pkt;

    AVCodecContext *actx;
    int audio_stream_idx;
    AVRational audio_enc_tb;
    AVRational audio_stream_tb;
    AVFrame *audio_frame;
    int audio_frame_size;
    uint32_t audio_sample_rate;
    bool audio_supports_small_last;
    float *audio_pending;
    size_t audio_pending_len;
    size_t audio_pending_cap;
    int64_t audio_next_pts;
    uint64_t audio_samples_encoded;
} EncodeHandle;

static void close_mux_only(EncodeHandle *h) {
    if (!h) return;
    if (h->yuv_frame) {
        av_frame_free(&h->yuv_frame);
    }
    if (h->audio_frame) {
        av_frame_free(&h->audio_frame);
    }
    if (h->pkt) {
        av_packet_free(&h->pkt);
    }
    if (h->vctx) {
        avcodec_free_context(&h->vctx);
    }
    if (h->actx) {
        avcodec_free_context(&h->actx);
    }
    if (h->octx) {
        if (h->octx->pb && !(h->octx->oformat->flags & AVFMT_NOFILE)) {
            avio_closep(&h->octx->pb);
        }
        avformat_free_context(h->octx);
        h->octx = NULL;
    }
    free(h->audio_pending);
    h->audio_pending = NULL;
    h->audio_pending_len = 0;
    h->audio_pending_cap = 0;
    h->mux_active = false;
}

static void fail_cleanup(EncodeHandle *h) {
    if (!h) return;
    close_mux_only(h);
    if (!h->finalized) {
        if (zonda_fd_valid(h->parent_fd) && h->temp_name) {
            zonda_unlinkat_utf8(h->parent_fd, h->parent_dir, h->temp_name);
        } else if (h->temp_path) {
            zonda_unlink_utf8(h->temp_path);
        }
    }
}

static void free_handle(EncodeHandle *h) {
    if (!h) return;
    fail_cleanup(h);
    if (zonda_fd_valid(h->parent_fd)) {
        zonda_close_fd(h->parent_fd);
        h->parent_fd = ZONDA_INVALID_FD;
    }
    free(h->final_path);
    free(h->temp_path);
    free(h->temp_name);
    free(h->parent_dir);
    free(h->root_dir);
    free(h);
}

static void append_unique_codec(
    const AVCodec **list,
    size_t *count,
    size_t cap,
    const AVCodec *cand
) {
    if (!cand || *count >= cap) return;
    for (size_t i = 0; i < *count; i++) {
        if (list[i] == cand || strcmp(list[i]->name, cand->name) == 0) {
            return;
        }
    }
    list[(*count)++] = cand;
}

static size_t collect_h264_encoders(const AVCodec **out, size_t cap) {
    size_t n = 0;
#if defined(__APPLE__)
    append_unique_codec(out, &n, cap, avcodec_find_encoder_by_name("h264_videotoolbox"));
#elif defined(_WIN32)
    append_unique_codec(out, &n, cap, avcodec_find_encoder_by_name("h264_mf"));
#endif
    // Local developer builds may link system FFmpeg with libx264; official LGPL
    // release builds omit libx264 and use OS hardware encoders + libopenh264 (ADR-0006).
    append_unique_codec(out, &n, cap, avcodec_find_encoder_by_name("libx264"));
    append_unique_codec(out, &n, cap, avcodec_find_encoder_by_name("libopenh264"));
    append_unique_codec(out, &n, cap, avcodec_find_encoder(AV_CODEC_ID_H264));
    return n;
}

static int open_h264_encoder(
    EncodeHandle *h,
    uint8_t crf,
    bool needs_global_header,
    AVRational enc_tb,
    AVRational fps_rat,
    const AVCodec **out_codec,
    char *err_buf,
    size_t err_cap
) {
    const AVCodec *cands[6];
    size_t cand_count = collect_h264_encoders(cands, sizeof(cands) / sizeof(cands[0]));
    if (cand_count == 0) {
        set_err(
            err_buf,
            err_cap,
            "no H.264 encoder (h264_videotoolbox / h264_mf / libx264 / libopenh264 / h264) available in FFmpeg runtime"
        );
        return ENCODE_ERR_ENCODE_FAILED;
    }

    uint32_t denom = h->fps_den > 0 ? h->fps_den : 1;
    uint32_t gop = h->fps_num / denom;
    if (gop < 1) gop = 1;
    if (gop > 60) gop = 60;

    int last_err = AVERROR_ENCODER_NOT_FOUND;
    const char *last_name = cands[0]->name;

    for (size_t i = 0; i < cand_count; i++) {
        const AVCodec *cand = cands[i];
        AVCodecContext *vctx = avcodec_alloc_context3(cand);
        if (!vctx) {
            set_err(err_buf, err_cap, "failed to create H.264 encoder context");
            return ENCODE_ERR_ENCODE_FAILED;
        }

        vctx->width = (int)h->width;
        vctx->height = (int)h->height;
        vctx->pix_fmt = AV_PIX_FMT_YUV420P;
        vctx->time_base = enc_tb;
        vctx->framerate = fps_rat;
        vctx->colorspace = AVCOL_SPC_BT709;
        vctx->color_range = AVCOL_RANGE_MPEG;
        vctx->color_primaries = AVCOL_PRI_BT709;
        vctx->color_trc = AVCOL_TRC_BT709;
        vctx->gop_size = (int)gop;
        vctx->max_b_frames = 0;
        if (needs_global_header) {
            vctx->flags |= AV_CODEC_FLAG_GLOBAL_HEADER;
        }

        AVDictionary *vopts = NULL;
        if (strcmp(cand->name, "libx264") == 0) {
            char crf_str[16];
            snprintf(crf_str, sizeof(crf_str), "%u", (unsigned)crf);
            av_dict_set(&vopts, "crf", crf_str, 0);
            av_dict_set(&vopts, "preset", "fast", 0);
            av_dict_set(&vopts, "profile", "high", 0);
        } else {
            uint64_t pps = (uint64_t)h->width * (uint64_t)h->height * (uint64_t)h->fps_num / (uint64_t)denom;
            uint64_t bps = pps * 4;
            if (bps < 1000000ULL) bps = 1000000ULL;
            if (bps > 20000000ULL) bps = 20000000ULL;
            vctx->bit_rate = (int64_t)bps;
            if (strcmp(cand->name, "libopenh264") == 0) {
                av_dict_set(&vopts, "allow_skip_frames", "0", 0);
            }
        }

        int ret = avcodec_open2(vctx, cand, &vopts);
        av_dict_free(&vopts);
        if (ret >= 0) {
            h->vctx = vctx;
            *out_codec = cand;
            snprintf(h->encoder_name, sizeof(h->encoder_name), "%s", cand->name);
            return ENCODE_OK;
        }

        last_err = ret;
        last_name = cand->name;
        avcodec_free_context(&vctx);
    }

    char avmsg[256];
    char msg[512];
    format_av_err(last_err, avmsg, sizeof(avmsg));
    snprintf(msg, sizeof(msg), "failed to open H.264 encoder `%s`: %s", last_name, avmsg);
    set_err(err_buf, err_cap, msg);
    return ENCODE_ERR_ENCODE_FAILED;
}

static const AVCodec *select_aac_encoder(void) {
    const AVCodec *c = avcodec_find_encoder_by_name("aac");
    if (c) return c;
    c = avcodec_find_encoder_by_name("libfdk_aac");
    if (c) return c;
    return avcodec_find_encoder(AV_CODEC_ID_AAC);
}

static int init_ffmpeg_mux(
    EncodeHandle *h,
    uint8_t crf,
    uint32_t audio_sample_rate,
    uint32_t audio_bit_rate,
    char *err_buf,
    size_t err_cap
) {
    ensure_ffmpeg_init();
    char avmsg[256];
    char msg[512];

    const AVCodec *acodec = NULL;
    if (h->has_audio) {
        acodec = select_aac_encoder();
        if (!acodec) {
            set_err(err_buf, err_cap, "no AAC encoder available in FFmpeg runtime");
            return ENCODE_ERR_ENCODE_FAILED;
        }
        snprintf(h->audio_encoder_name, sizeof(h->audio_encoder_name), "%s", acodec->name);
    }

    int ret = avformat_alloc_output_context2(&h->octx, NULL, "mp4", h->temp_path);
    if (ret < 0 || !h->octx) {
        format_av_err(ret, avmsg, sizeof(avmsg));
        snprintf(msg, sizeof(msg), "failed to open MP4 muxer at %s: %s", h->temp_path, avmsg);
        set_err(err_buf, err_cap, msg);
        return ENCODE_ERR_ENCODE_FAILED;
    }

    if (!(h->octx->oformat->flags & AVFMT_NOFILE)) {
        ret = avio_open(&h->octx->pb, h->temp_path, AVIO_FLAG_WRITE);
        if (ret < 0) {
            format_av_err(ret, avmsg, sizeof(avmsg));
            snprintf(msg, sizeof(msg), "failed to open MP4 muxer at %s: %s", h->temp_path, avmsg);
            set_err(err_buf, err_cap, msg);
            return ENCODE_ERR_ENCODE_FAILED;
        }
    }

    bool needs_global_header = (h->octx->oformat->flags & AVFMT_GLOBALHEADER) != 0;
    AVRational enc_tb = { (int)h->fps_den, (int)h->fps_num };
    AVRational fps_rat = { (int)h->fps_num, (int)h->fps_den };

    const AVCodec *vcodec = NULL;
    int open_rc = open_h264_encoder(
        h, crf, needs_global_header, enc_tb, fps_rat, &vcodec, err_buf, err_cap
    );
    if (open_rc != ENCODE_OK) {
        return open_rc;
    }

    AVStream *ost = avformat_new_stream(h->octx, vcodec);
    if (!ost) {
        set_err(err_buf, err_cap, "failed to add H.264 video stream");
        return ENCODE_ERR_ENCODE_FAILED;
    }
    h->video_stream_idx = ost->index;

    ret = avcodec_parameters_from_context(ost->codecpar, h->vctx);
    if (ret < 0) {
        format_av_err(ret, avmsg, sizeof(avmsg));
        snprintf(msg, sizeof(msg), "failed to copy H.264 codec parameters: %s", avmsg);
        set_err(err_buf, err_cap, msg);
        return ENCODE_ERR_ENCODE_FAILED;
    }
    ost->time_base = enc_tb;
    ost->avg_frame_rate = fps_rat;
    h->video_enc_tb = enc_tb;

    // Optional AAC audio stream.
    AVStream *aost = NULL;
    if (h->has_audio && acodec) {
        AVRational audio_tb = { 1, (int)audio_sample_rate };
        aost = avformat_new_stream(h->octx, acodec);
        if (!aost) {
            set_err(err_buf, err_cap, "failed to add AAC audio stream");
            return ENCODE_ERR_ENCODE_FAILED;
        }
        h->audio_stream_idx = aost->index;

        h->actx = avcodec_alloc_context3(acodec);
        if (!h->actx) {
            set_err(err_buf, err_cap, "failed to create AAC encoder context");
            return ENCODE_ERR_ENCODE_FAILED;
        }
        h->actx->sample_rate = (int)audio_sample_rate;
        av_channel_layout_default(&h->actx->ch_layout, 2);
        h->actx->sample_fmt = AV_SAMPLE_FMT_FLTP;
        h->actx->time_base = audio_tb;
        h->actx->bit_rate = (int64_t)audio_bit_rate;
        if (needs_global_header) {
            h->actx->flags |= AV_CODEC_FLAG_GLOBAL_HEADER;
        }

        ret = avcodec_open2(h->actx, acodec, NULL);
        if (ret < 0) {
            format_av_err(ret, avmsg, sizeof(avmsg));
            snprintf(msg, sizeof(msg), "failed to open AAC encoder `%s`: %s", h->audio_encoder_name, avmsg);
            set_err(err_buf, err_cap, msg);
            return ENCODE_ERR_ENCODE_FAILED;
        }

        h->audio_frame_size = (h->actx->frame_size > 0) ? h->actx->frame_size : 1024;
        h->audio_sample_rate = audio_sample_rate;
        h->audio_supports_small_last =
            (acodec->capabilities & (AV_CODEC_CAP_SMALL_LAST_FRAME | AV_CODEC_CAP_VARIABLE_FRAME_SIZE)) != 0;

        ret = avcodec_parameters_from_context(aost->codecpar, h->actx);
        if (ret < 0) {
            format_av_err(ret, avmsg, sizeof(avmsg));
            snprintf(msg, sizeof(msg), "failed to copy AAC codec parameters: %s", avmsg);
            set_err(err_buf, err_cap, msg);
            return ENCODE_ERR_ENCODE_FAILED;
        }
        aost->time_base = audio_tb;
        h->audio_enc_tb = audio_tb;

        h->audio_pending_cap = (size_t)h->audio_frame_size * 2;
        h->audio_pending = malloc(h->audio_pending_cap * sizeof(float));
        if (!h->audio_pending) {
            set_err(err_buf, err_cap, "out of memory");
            return ENCODE_ERR_ENCODE_FAILED;
        }
        h->audio_frame = av_frame_alloc();
        if (!h->audio_frame) {
            set_err(err_buf, err_cap, "failed to allocate AAC audio frame");
            return ENCODE_ERR_ENCODE_FAILED;
        }
    }

    AVDictionary *mux_opts = NULL;
    av_dict_set(&mux_opts, "movflags", "faststart", 0);
    ret = avformat_write_header(h->octx, &mux_opts);
    av_dict_free(&mux_opts);
    if (ret < 0) {
        format_av_err(ret, avmsg, sizeof(avmsg));
        snprintf(msg, sizeof(msg), "failed to write MP4 header: %s", avmsg);
        set_err(err_buf, err_cap, msg);
        return ENCODE_ERR_ENCODE_FAILED;
    }

    h->video_stream_tb = h->octx->streams[h->video_stream_idx]->time_base;
    if (h->has_audio && aost) {
        h->audio_stream_tb = h->octx->streams[h->audio_stream_idx]->time_base;
    }

    h->yuv_frame = av_frame_alloc();
    h->pkt = av_packet_alloc();
    if (!h->yuv_frame || !h->pkt) {
        set_err(err_buf, err_cap, "failed to allocate FFmpeg frame or packet");
        return ENCODE_ERR_ENCODE_FAILED;
    }
    h->yuv_frame->format = AV_PIX_FMT_YUV420P;
    h->yuv_frame->width = (int)h->width;
    h->yuv_frame->height = (int)h->height;
    h->yuv_frame->colorspace = AVCOL_SPC_BT709;
    h->yuv_frame->color_range = AVCOL_RANGE_MPEG;
    ret = av_frame_get_buffer(h->yuv_frame, 32);
    if (ret < 0) {
        format_av_err(ret, avmsg, sizeof(avmsg));
        snprintf(msg, sizeof(msg), "failed to allocate YUV420P buffer: %s", avmsg);
        set_err(err_buf, err_cap, msg);
        return ENCODE_ERR_ENCODE_FAILED;
    }

    h->mux_active = true;
    return ENCODE_OK;
}

static int drain_packets(
    EncodeHandle *h,
    AVCodecContext *ctx,
    int stream_idx,
    AVRational enc_tb,
    AVRational stream_tb,
    bool ensure_duration,
    const char *label,
    char *err_buf,
    size_t err_cap
) {
    char avmsg[256];
    char msg[512];
    for (;;) {
        int ret = avcodec_receive_packet(ctx, h->pkt);
        if (ret == AVERROR(EAGAIN) || ret == AVERROR_EOF) {
            return ENCODE_OK;
        }
        if (ret < 0) {
            format_av_err(ret, avmsg, sizeof(avmsg));
            snprintf(msg, sizeof(msg), "%s encoder receive_packet failed: %s", label, avmsg);
            set_err(err_buf, err_cap, msg);
            return ENCODE_ERR_ENCODE_FAILED;
        }
        h->pkt->stream_index = stream_idx;
        if (ensure_duration && h->pkt->duration <= 0) {
            h->pkt->duration = 1;
        }
        av_packet_rescale_ts(h->pkt, enc_tb, stream_tb);
        ret = av_interleaved_write_frame(h->octx, h->pkt);
        av_packet_unref(h->pkt);
        if (ret < 0) {
            format_av_err(ret, avmsg, sizeof(avmsg));
            snprintf(msg, sizeof(msg), "failed to mux %s packet: %s", label, avmsg);
            set_err(err_buf, err_cap, msg);
            return ENCODE_ERR_ENCODE_FAILED;
        }
    }
}

static int drain_video_packets(EncodeHandle *h, char *err_buf, size_t err_cap) {
    return drain_packets(
        h, h->vctx, h->video_stream_idx, h->video_enc_tb, h->video_stream_tb, true, "H.264", err_buf, err_cap
    );
}

static int drain_audio_packets(EncodeHandle *h, char *err_buf, size_t err_cap) {
    return drain_packets(
        h, h->actx, h->audio_stream_idx, h->audio_enc_tb, h->audio_stream_tb, false, "AAC audio", err_buf, err_cap
    );
}

static int send_audio_chunk(
    EncodeHandle *h,
    const float *interleaved,
    size_t interleaved_len,
    int padded_samples,
    char *err_buf,
    size_t err_cap
) {
    char avmsg[256];
    char msg[512];

    av_frame_unref(h->audio_frame);
    h->audio_frame->format = AV_SAMPLE_FMT_FLTP;
    h->audio_frame->nb_samples = padded_samples;
    h->audio_frame->sample_rate = (int)h->audio_sample_rate;
    int ret = av_channel_layout_copy(&h->audio_frame->ch_layout, &h->actx->ch_layout);
    if (ret < 0) {
        set_err(err_buf, err_cap, "failed to set stereo channel layout on audio frame");
        return ENCODE_ERR_ENCODE_FAILED;
    }
    ret = av_frame_get_buffer(h->audio_frame, 0);
    if (ret < 0 || !h->audio_frame->data[0] || !h->audio_frame->data[1]) {
        set_err(err_buf, err_cap, "failed to allocate planar stereo audio frame for AAC encoding");
        return ENCODE_ERR_ENCODE_FAILED;
    }
    h->audio_frame->pts = h->audio_next_pts;

    size_t input_frames = interleaved_len / 2;
    float *left = (float *)h->audio_frame->data[0];
    float *right = (float *)h->audio_frame->data[1];
    for (int i = 0; i < padded_samples; i++) {
        size_t idx = (size_t)i;
        if (idx < input_frames) {
            left[i] = soft_clip_sample((double)interleaved[idx * 2]);
            right[i] = soft_clip_sample((double)interleaved[idx * 2 + 1]);
        } else {
            left[i] = 0.0f;
            right[i] = 0.0f;
        }
    }

    ret = avcodec_send_frame(h->actx, h->audio_frame);
    if (ret < 0) {
        format_av_err(ret, avmsg, sizeof(avmsg));
        snprintf(msg, sizeof(msg), "AAC encoder send_frame failed: %s", avmsg);
        set_err(err_buf, err_cap, msg);
        return ENCODE_ERR_ENCODE_FAILED;
    }

    if (h->audio_next_pts > INT64_MAX - (int64_t)padded_samples) {
        set_err(err_buf, err_cap, "audio PTS overflowed i64");
        return ENCODE_ERR_ENCODE_FAILED;
    }
    h->audio_next_pts += (int64_t)padded_samples;
    h->audio_samples_encoded += (uint64_t)input_frames;

    return drain_audio_packets(h, err_buf, err_cap);
}

static int write_rgba8_to_bt709_yuv420p(
    const uint8_t *rgba8,
    EncodeHandle *h,
    char *err_buf,
    size_t err_cap
) {
    int ret = av_frame_make_writable(h->yuv_frame);
    if (ret < 0) {
        set_err(err_buf, err_cap, "failed to make YUV420P frame writable");
        return ENCODE_ERR_ENCODE_FAILED;
    }

    size_t w = (size_t)h->width;
    size_t h_px = (size_t)h->height;
    size_t uv_w = w / 2;
    size_t uv_h = h_px / 2;
    int y_stride = h->yuv_frame->linesize[0];
    int u_stride = h->yuv_frame->linesize[1];
    int v_stride = h->yuv_frame->linesize[2];

    if (y_stride < (int)w || u_stride < (int)uv_w || v_stride < (int)uv_w) {
        set_err(err_buf, err_cap, "FFmpeg YUV420P frame strides smaller than dimensions");
        return ENCODE_ERR_ENCODE_FAILED;
    }

    uint8_t *y_plane = h->yuv_frame->data[0];
    for (size_t row = 0; row < h_px; row++) {
        const uint8_t *src = rgba8 + row * w * 4;
        uint8_t *dst = y_plane + row * (size_t)y_stride;
        for (size_t x = 0; x < w; x++) {
            float r, g, b;
            straight_rgba_to_rgb_over_black(src[x * 4], src[x * 4 + 1], src[x * 4 + 2], src[x * 4 + 3], &r, &g, &b);
            float y_norm = 0.2126f * r + 0.7152f * g + 0.0722f * b;
            float y_val = roundf(16.0f + 219.0f * y_norm);
            if (y_val < 16.0f) y_val = 16.0f;
            if (y_val > 235.0f) y_val = 235.0f;
            dst[x] = (uint8_t)y_val;
        }
    }

    uint8_t *u_plane = h->yuv_frame->data[1];
    uint8_t *v_plane = h->yuv_frame->data[2];
    for (size_t by = 0; by < uv_h; by++) {
        const uint8_t *row0 = rgba8 + (by * 2) * w * 4;
        const uint8_t *row1 = rgba8 + (by * 2 + 1) * w * 4;
        uint8_t *u_row = u_plane + by * (size_t)u_stride;
        uint8_t *v_row = v_plane + by * (size_t)v_stride;
        for (size_t bx = 0; bx < uv_w; bx++) {
            const uint8_t *p00 = row0 + (bx * 2) * 4;
            const uint8_t *p01 = row0 + (bx * 2 + 1) * 4;
            const uint8_t *p10 = row1 + (bx * 2) * 4;
            const uint8_t *p11 = row1 + (bx * 2 + 1) * 4;

            float r00, g00, b00, r01, g01, b01, r10, g10, b10, r11, g11, b11;
            straight_rgba_to_rgb_over_black(p00[0], p00[1], p00[2], p00[3], &r00, &g00, &b00);
            straight_rgba_to_rgb_over_black(p01[0], p01[1], p01[2], p01[3], &r01, &g01, &b01);
            straight_rgba_to_rgb_over_black(p10[0], p10[1], p10[2], p10[3], &r10, &g10, &b10);
            straight_rgba_to_rgb_over_black(p11[0], p11[1], p11[2], p11[3], &r11, &g11, &b11);

            float r = 0.25f * (r00 + r01 + r10 + r11);
            float g = 0.25f * (g00 + g01 + g10 + g11);
            float b = 0.25f * (b00 + b01 + b10 + b11);

            float y_norm = 0.2126f * r + 0.7152f * g + 0.0722f * b;
            float cb_norm = (b - y_norm) / 1.8556f;
            float cr_norm = (r - y_norm) / 1.5748f;

            float u_val = roundf(128.0f + 224.0f * cb_norm);
            if (u_val < 16.0f) u_val = 16.0f;
            if (u_val > 240.0f) u_val = 240.0f;
            u_row[bx] = (uint8_t)u_val;

            float v_val = roundf(128.0f + 224.0f * cr_norm);
            if (v_val < 16.0f) v_val = 16.0f;
            if (v_val > 240.0f) v_val = 240.0f;
            v_row[bx] = (uint8_t)v_val;
        }
    }
    return ENCODE_OK;
}

static int open_handle_common(
    char *final_path,
    char *parent_dir,
    char *root_dir,
    bool is_project_root,
    uint32_t width,
    uint32_t height,
    uint32_t fps_num,
    uint32_t fps_den,
    uint64_t total_frames,
    uint8_t crf,
    bool has_audio,
    uint32_t audio_sample_rate,
    uint32_t audio_bit_rate,
    uint64_t *out_handle,
    char *err_buf,
    size_t err_cap,
    int32_t *out_errno
) {
    if (validate_encode_dims(width, height, err_buf, err_cap) != ENCODE_OK) {
        free(final_path);
        free(parent_dir);
        free(root_dir);
        return ENCODE_ERR_ENCODE_FAILED;
    }

    zonda_file_id pfd_st;
    zonda_fd_t parent_fd = zonda_open_dir_nofollow(parent_dir, &pfd_st);
    if (!zonda_fd_valid(parent_fd)) {
        int e = errno;
        if (e == ELOOP || e == ENOTDIR) {
            set_err(err_buf, err_cap, parent_dir);
            free(final_path);
            free(parent_dir);
            free(root_dir);
            return ENCODE_ERR_PATH_TRAVERSAL;
        }
        *out_errno = e;
        set_err(err_buf, err_cap, parent_dir);
        free(final_path);
        free(parent_dir);
        free(root_dir);
        return ENCODE_ERR_IO;
    }

    char *temp_path = NULL;
    int rc = reserve_staged_temp_mp4(parent_dir, &temp_path, err_buf, err_cap, out_errno);
    if (rc != ENCODE_OK) {
        zonda_close_fd(parent_fd);
        free(final_path);
        free(parent_dir);
        free(root_dir);
        return rc;
    }

    const char *slash = zonda_last_sep(temp_path, strlen(temp_path));
    char *temp_name = zonda_strdup(slash ? (slash + 1) : temp_path);

    EncodeHandle *h = calloc(1, sizeof(EncodeHandle));
    if (!h || !temp_name) {
        free(h);
        free(temp_name);
        zonda_unlink_utf8(temp_path);
        zonda_close_fd(parent_fd);
        free(temp_path);
        free(final_path);
        free(parent_dir);
        free(root_dir);
        set_err(err_buf, err_cap, "out of memory");
        return ENCODE_ERR_ENCODE_FAILED;
    }

    h->width = width;
    h->height = height;
    h->fps_num = fps_num;
    h->fps_den = fps_den;
    h->total_frames = total_frames;
    h->final_path = final_path;
    h->temp_path = temp_path;
    h->temp_name = temp_name;
    h->parent_dir = parent_dir;
    h->root_dir = root_dir;
    h->parent_fd = parent_fd;
    h->parent_dev = pfd_st.dev;
    h->parent_ino = pfd_st.ino;
    h->is_project_root = is_project_root;
    h->has_audio = has_audio;

    rc = init_ffmpeg_mux(h, crf, audio_sample_rate, audio_bit_rate, err_buf, err_cap);
    if (rc != ENCODE_OK) {
        free_handle(h);
        return rc;
    }

    *out_handle = (uint64_t)(uintptr_t)h;
    return ENCODE_OK;
}

int32_t encode_open_project(
    const uint8_t *project_dir_ptr,
    size_t project_dir_len,
    const uint8_t *rel_out_ptr,
    size_t rel_out_len,
    uint32_t width,
    uint32_t height,
    uint32_t fps_num,
    uint32_t fps_den,
    uint64_t total_frames,
    uint8_t crf,
    uint32_t has_audio,
    uint32_t audio_sample_rate,
    uint32_t audio_bit_rate,
    uint64_t *out_handle,
    uint8_t *err_buf,
    size_t err_cap,
    int32_t *out_errno
) {
    *out_handle = 0;
    *out_errno = 0;
    char *ebuf = (char *)err_buf;

    if (has_forbidden_path_bytes_or_parent(project_dir_ptr, project_dir_len)) {
        char *p = dup_slice(project_dir_ptr, project_dir_len);
        set_err(ebuf, err_cap, p ? p : "");
        free(p);
        return ENCODE_ERR_PATH_TRAVERSAL;
    }

    SegList segs = {0};
    int rc = parse_export_relative_segments(rel_out_ptr, rel_out_len, &segs, ebuf, err_cap);
    if (rc != ENCODE_OK) return rc;

    char *project_dir = dup_slice(project_dir_ptr, project_dir_len);
    char *rel_str = dup_slice(rel_out_ptr, rel_out_len);
    if (!project_dir || !rel_str) {
        free(project_dir);
        free(rel_str);
        seglist_free(&segs);
        set_err(ebuf, err_cap, "out of memory");
        return ENCODE_ERR_ENCODE_FAILED;
    }

    char *canonical_project = zonda_realpath_utf8(project_dir);
    if (!canonical_project) {
        *out_errno = errno;
        set_err(ebuf, err_cap, project_dir);
        free(project_dir);
        free(rel_str);
        seglist_free(&segs);
        return ENCODE_ERR_IO;
    }
    zonda_file_id pst;
    if (zonda_stat_utf8(canonical_project, &pst) != 0 || !pst.is_dir) {
        set_err(ebuf, err_cap, canonical_project);
        free(canonical_project);
        free(project_dir);
        free(rel_str);
        seglist_free(&segs);
        return ENCODE_ERR_NOT_A_DIRECTORY;
    }
    free(project_dir);

    char *exports_candidate = zonda_path_join2(canonical_project, "exports");
    if (!exports_candidate) {
        free(canonical_project);
        free(rel_str);
        seglist_free(&segs);
        set_err(ebuf, err_cap, "out of memory");
        return ENCODE_ERR_ENCODE_FAILED;
    }
    zonda_file_id est;
    if (zonda_lstat_utf8(exports_candidate, &est) == 0 && est.is_symlink) {
        set_err(ebuf, err_cap, exports_candidate);
        free(exports_candidate);
        free(canonical_project);
        free(rel_str);
        seglist_free(&segs);
        return ENCODE_ERR_PATH_TRAVERSAL;
    }
    char *existing_exports = NULL;
    rc = verify_existing_child_within_root(canonical_project, "exports", &existing_exports, ebuf, err_cap, out_errno);
    if (rc != ENCODE_OK) {
        free(exports_candidate);
        free(canonical_project);
        free(rel_str);
        seglist_free(&segs);
        return rc;
    }
    char *exports_root = NULL;
    if (existing_exports) {
        zonda_file_id xst;
        if (zonda_stat_utf8(existing_exports, &xst) != 0 || !xst.is_dir) {
            set_err(ebuf, err_cap, existing_exports);
            free(existing_exports);
            free(exports_candidate);
            free(canonical_project);
            free(rel_str);
            seglist_free(&segs);
            return ENCODE_ERR_NOT_A_DIRECTORY;
        }
        exports_root = existing_exports;
        free(exports_candidate);
    } else {
        exports_root = exports_candidate;
    }

    char *final_path = NULL;
    rc = resolve_segments_within_root(exports_root, &segs, rel_str, &final_path, ebuf, err_cap, out_errno);
    free(exports_root);
    free(rel_str);
    seglist_free(&segs);
    if (rc != ENCODE_OK) {
        free(canonical_project);
        return rc;
    }

    rc = reject_symlink_or_dir(final_path, ebuf, err_cap, out_errno);
    if (rc != ENCODE_OK) {
        free(final_path);
        free(canonical_project);
        return rc;
    }

    char *parent_dir = zonda_path_parent(final_path);
    if (!parent_dir) {
        set_err(ebuf, err_cap, final_path);
        free(final_path);
        free(canonical_project);
        return ENCODE_ERR_PATH_TRAVERSAL;
    }

    char *expected_exports = zonda_path_join2(canonical_project, "exports");
    if (!expected_exports || !zonda_path_is_within(parent_dir, expected_exports)) {
        set_err(ebuf, err_cap, parent_dir);
        free(expected_exports);
        free(parent_dir);
        free(final_path);
        free(canonical_project);
        return ENCODE_ERR_PATH_TRAVERSAL;
    }
    free(expected_exports);

    rc = validate_encode_dims(width, height, ebuf, err_cap);
    if (rc != ENCODE_OK) {
        free(parent_dir);
        free(final_path);
        free(canonical_project);
        return rc;
    }

    rc = mkdir_p(parent_dir, ebuf, err_cap, out_errno);
    if (rc != ENCODE_OK) {
        free(parent_dir);
        free(final_path);
        free(canonical_project);
        return rc;
    }

    rc = verify_export_parent_unchanged(true, canonical_project, parent_dir, ebuf, err_cap, out_errno);
    if (rc != ENCODE_OK) {
        free(parent_dir);
        free(final_path);
        free(canonical_project);
        return rc;
    }

    return open_handle_common(
        final_path, parent_dir, canonical_project, true,
        width, height, fps_num, fps_den, total_frames, crf,
        has_audio != 0, audio_sample_rate, audio_bit_rate,
        out_handle, ebuf, err_cap, out_errno
    );
}

int32_t encode_open_in_dir(
    const uint8_t *output_dir_ptr,
    size_t output_dir_len,
    const uint8_t *rel_out_ptr,
    size_t rel_out_len,
    uint32_t width,
    uint32_t height,
    uint32_t fps_num,
    uint32_t fps_den,
    uint64_t total_frames,
    uint8_t crf,
    uint32_t has_audio,
    uint32_t audio_sample_rate,
    uint32_t audio_bit_rate,
    uint64_t *out_handle,
    uint8_t *err_buf,
    size_t err_cap,
    int32_t *out_errno
) {
    *out_handle = 0;
    *out_errno = 0;
    char *ebuf = (char *)err_buf;

    if (has_forbidden_path_bytes_or_parent(output_dir_ptr, output_dir_len)) {
        char *p = dup_slice(output_dir_ptr, output_dir_len);
        set_err(ebuf, err_cap, p ? p : "");
        free(p);
        return ENCODE_ERR_PATH_TRAVERSAL;
    }

    SegList segs = {0};
    int rc = parse_export_relative_segments(rel_out_ptr, rel_out_len, &segs, ebuf, err_cap);
    if (rc != ENCODE_OK) return rc;

    char *output_dir = dup_slice(output_dir_ptr, output_dir_len);
    char *rel_str = dup_slice(rel_out_ptr, rel_out_len);
    if (!output_dir || !rel_str) {
        free(output_dir);
        free(rel_str);
        seglist_free(&segs);
        set_err(ebuf, err_cap, "out of memory");
        return ENCODE_ERR_ENCODE_FAILED;
    }

    char *resolved_base = NULL;
    zonda_file_id ost;
    if (zonda_lstat_utf8(output_dir, &ost) == 0) {
        char *canon = zonda_realpath_utf8(output_dir);
        if (!canon) {
            int e = errno;
            free(output_dir);
            free(rel_str);
            seglist_free(&segs);
            if (e == ENOENT) {
                set_err(ebuf, err_cap, "dangling symlink output_dir");
                return ENCODE_ERR_PATH_TRAVERSAL;
            }
            *out_errno = e;
            set_err(ebuf, err_cap, "failed to canonicalize output_dir");
            return ENCODE_ERR_IO;
        }
        zonda_file_id cst;
        if (zonda_stat_utf8(canon, &cst) != 0 || !cst.is_dir) {
            set_err(ebuf, err_cap, canon);
            free(canon);
            free(output_dir);
            free(rel_str);
            seglist_free(&segs);
            return ENCODE_ERR_NOT_A_DIRECTORY;
        }
        resolved_base = canon;
    } else if (errno == ENOENT) {
        rc = resolve_nonexistent_dir_anchor(output_dir, &resolved_base, ebuf, err_cap, out_errno);
        if (rc != ENCODE_OK) {
            free(output_dir);
            free(rel_str);
            seglist_free(&segs);
            return rc;
        }
    } else {
        *out_errno = errno;
        set_err(ebuf, err_cap, output_dir);
        free(output_dir);
        free(rel_str);
        seglist_free(&segs);
        return ENCODE_ERR_IO;
    }

    char *final_path = NULL;
    rc = resolve_segments_within_root(resolved_base, &segs, rel_str, &final_path, ebuf, err_cap, out_errno);
    free(resolved_base);
    free(rel_str);
    seglist_free(&segs);
    if (rc != ENCODE_OK) {
        free(output_dir);
        return rc;
    }

    rc = reject_symlink_or_dir(final_path, ebuf, err_cap, out_errno);
    if (rc != ENCODE_OK) {
        free(final_path);
        free(output_dir);
        return rc;
    }

    char *parent_dir = zonda_path_parent(final_path);
    if (!parent_dir) {
        set_err(ebuf, err_cap, final_path);
        free(final_path);
        free(output_dir);
        return ENCODE_ERR_PATH_TRAVERSAL;
    }

    rc = validate_encode_dims(width, height, ebuf, err_cap);
    if (rc != ENCODE_OK) {
        free(parent_dir);
        free(final_path);
        free(output_dir);
        return rc;
    }

    rc = mkdir_p(output_dir, ebuf, err_cap, out_errno);
    if (rc != ENCODE_OK) {
        free(parent_dir);
        free(final_path);
        free(output_dir);
        return rc;
    }
    char *canonical_base = zonda_realpath_utf8(output_dir);
    if (!canonical_base) {
        int e = errno;
        *out_errno = e;
        set_err(ebuf, err_cap, output_dir);
        free(output_dir);
        free(parent_dir);
        free(final_path);
        return ENCODE_ERR_IO;
    }
    free(output_dir);
    if (!zonda_path_is_within(parent_dir, canonical_base)) {
        set_err(ebuf, err_cap, parent_dir);
        free(canonical_base);
        free(parent_dir);
        free(final_path);
        return ENCODE_ERR_PATH_TRAVERSAL;
    }

    rc = mkdir_p(parent_dir, ebuf, err_cap, out_errno);
    if (rc != ENCODE_OK) {
        free(canonical_base);
        free(parent_dir);
        free(final_path);
        return rc;
    }

    rc = verify_export_parent_unchanged(false, canonical_base, parent_dir, ebuf, err_cap, out_errno);
    if (rc != ENCODE_OK) {
        free(canonical_base);
        free(parent_dir);
        free(final_path);
        return rc;
    }

    return open_handle_common(
        final_path, parent_dir, canonical_base, false,
        width, height, fps_num, fps_den, total_frames, crf,
        has_audio != 0, audio_sample_rate, audio_bit_rate,
        out_handle, ebuf, err_cap, out_errno
    );
}

int32_t encode_frame_rgba(
    uint64_t handle_raw,
    const uint8_t *rgba_ptr,
    size_t rgba_len,
    uint64_t frame_index,
    uint8_t *err_buf,
    size_t err_cap
) {
    EncodeHandle *h = (EncodeHandle *)(uintptr_t)handle_raw;
    char *ebuf = (char *)err_buf;
    char msg[256];

    if (!h || !h->mux_active) {
        set_err(ebuf, err_cap, "encoder is no longer active");
        return ENCODE_ERR_ENCODE_FAILED;
    }

    if (!rgba_ptr) {
        set_err(ebuf, err_cap, "RGBA frame buffer pointer is NULL");
        fail_cleanup(h);
        return ENCODE_ERR_ENCODE_FAILED;
    }

    uint64_t expected_len = (uint64_t)h->width * (uint64_t)h->height * 4ULL;
    if ((uint64_t)rgba_len != expected_len) {
        snprintf(msg, sizeof(msg),
                 "RGBA frame buffer length %zu does not match expected %llu bytes for %ux%u",
                 rgba_len, (unsigned long long)expected_len, h->width, h->height);
        set_err(ebuf, err_cap, msg);
        fail_cleanup(h);
        return ENCODE_ERR_ENCODE_FAILED;
    }
    if (frame_index != h->frames_encoded) {
        snprintf(msg, sizeof(msg),
                 "out-of-order frame index %llu (expected %llu)",
                 (unsigned long long)frame_index, (unsigned long long)h->frames_encoded);
        set_err(ebuf, err_cap, msg);
        fail_cleanup(h);
        return ENCODE_ERR_ENCODE_FAILED;
    }
    if (frame_index >= h->total_frames) {
        snprintf(msg, sizeof(msg),
                 "frame index %llu exceeds configured total_frames %llu",
                 (unsigned long long)frame_index, (unsigned long long)h->total_frames);
        set_err(ebuf, err_cap, msg);
        fail_cleanup(h);
        return ENCODE_ERR_ENCODE_FAILED;
    }
    if (frame_index > (uint64_t)INT64_MAX) {
        set_err(ebuf, err_cap, "frame index overflowed i64 PTS");
        fail_cleanup(h);
        return ENCODE_ERR_ENCODE_FAILED;
    }

    int rc = write_rgba8_to_bt709_yuv420p(rgba_ptr, h, ebuf, err_cap);
    if (rc != ENCODE_OK) {
        fail_cleanup(h);
        return rc;
    }
    h->yuv_frame->pts = (int64_t)frame_index;
    h->yuv_frame->colorspace = AVCOL_SPC_BT709;
    h->yuv_frame->color_range = AVCOL_RANGE_MPEG;

    int ret = avcodec_send_frame(h->vctx, h->yuv_frame);
    if (ret < 0) {
        char avmsg[160];
        format_av_err(ret, avmsg, sizeof(avmsg));
        snprintf(msg, sizeof(msg), "H.264 encoder send_frame failed at frame %llu: %s",
                 (unsigned long long)frame_index, avmsg);
        set_err(ebuf, err_cap, msg);
        fail_cleanup(h);
        return ENCODE_ERR_ENCODE_FAILED;
    }

    rc = drain_video_packets(h, ebuf, err_cap);
    if (rc != ENCODE_OK) {
        fail_cleanup(h);
        return rc;
    }

    h->frames_encoded++;
    return ENCODE_OK;
}

int32_t encode_audio_pcm_f32(
    uint64_t handle_raw,
    const float *samples_ptr,
    size_t samples_len,
    uint8_t *err_buf,
    size_t err_cap
) {
    EncodeHandle *h = (EncodeHandle *)(uintptr_t)handle_raw;
    char *ebuf = (char *)err_buf;
    char msg[256];

    if (!h) {
        set_err(ebuf, err_cap, "encoder is no longer active");
        return ENCODE_ERR_ENCODE_FAILED;
    }
    if (samples_len % 2 != 0) {
        snprintf(msg, sizeof(msg), "interleaved stereo PCM length %zu must be even", samples_len);
        set_err(ebuf, err_cap, msg);
        fail_cleanup(h);
        return ENCODE_ERR_ENCODE_FAILED;
    }
    if (samples_len > 0 && !samples_ptr) {
        set_err(ebuf, err_cap, "audio PCM buffer pointer is NULL");
        fail_cleanup(h);
        return ENCODE_ERR_ENCODE_FAILED;
    }
    for (size_t i = 0; i < samples_len; i++) {
        if (!isfinite(samples_ptr[i])) {
            set_err(ebuf, err_cap, "audio PCM buffer contains non-finite (NaN/Inf) samples");
            fail_cleanup(h);
            return ENCODE_ERR_ENCODE_FAILED;
        }
    }
    if (samples_len == 0) {
        return ENCODE_OK;
    }
    if (!h->mux_active) {
        set_err(ebuf, err_cap, "encoder is no longer active");
        return ENCODE_ERR_ENCODE_FAILED;
    }
    if (!h->has_audio || !h->actx) {
        set_err(ebuf, err_cap, "audio stream is not enabled in Mp4EncodeConfig");
        fail_cleanup(h);
        return ENCODE_ERR_ENCODE_FAILED;
    }

    if (h->audio_pending_len + samples_len > h->audio_pending_cap) {
        size_t new_cap = h->audio_pending_cap ? h->audio_pending_cap : 2048;
        while (new_cap < h->audio_pending_len + samples_len) {
            if (new_cap > SIZE_MAX / 2) {
                set_err(ebuf, err_cap, "audio buffer overflow");
                fail_cleanup(h);
                return ENCODE_ERR_ENCODE_FAILED;
            }
            new_cap *= 2;
        }
        float *grown = realloc(h->audio_pending, new_cap * sizeof(float));
        if (!grown) {
            set_err(ebuf, err_cap, "out of memory");
            fail_cleanup(h);
            return ENCODE_ERR_ENCODE_FAILED;
        }
        h->audio_pending = grown;
        h->audio_pending_cap = new_cap;
    }
    memcpy(h->audio_pending + h->audio_pending_len, samples_ptr, samples_len * sizeof(float));
    h->audio_pending_len += samples_len;

    size_t chunk_floats = (size_t)h->audio_frame_size * 2;
    size_t consumed = 0;
    while (h->audio_pending_len - consumed >= chunk_floats) {
        int rc = send_audio_chunk(
            h, h->audio_pending + consumed, chunk_floats, h->audio_frame_size, ebuf, err_cap
        );
        if (rc != ENCODE_OK) {
            fail_cleanup(h);
            return rc;
        }
        consumed += chunk_floats;
    }
    if (consumed > 0) {
        size_t rem = h->audio_pending_len - consumed;
        if (rem > 0) {
            memmove(h->audio_pending, h->audio_pending + consumed, rem * sizeof(float));
        }
        h->audio_pending_len = rem;
    }
    return ENCODE_OK;
}

int32_t encode_finish(
    uint64_t handle_raw,
    uint8_t *err_buf,
    size_t err_cap,
    int32_t *out_errno
) {
    EncodeHandle *h = (EncodeHandle *)(uintptr_t)handle_raw;
    *out_errno = 0;
    char *ebuf = (char *)err_buf;
    char avmsg[256];
    char msg[512];

    if (!h) {
        set_err(ebuf, err_cap, "encoder was already closed or failed");
        return ENCODE_ERR_ENCODE_FAILED;
    }
    if (h->frames_encoded == 0) {
        set_err(ebuf, err_cap, "cannot finish MP4 export with 0 encoded frames");
        fail_cleanup(h);
        return ENCODE_ERR_ENCODE_FAILED;
    }
    if (!h->mux_active) {
        set_err(ebuf, err_cap, "encoder was already closed or failed");
        fail_cleanup(h);
        return ENCODE_ERR_ENCODE_FAILED;
    }

    int ret = avcodec_send_frame(h->vctx, NULL);
    if (ret < 0) {
        format_av_err(ret, avmsg, sizeof(avmsg));
        snprintf(msg, sizeof(msg), "H.264 encoder send_eof failed: %s", avmsg);
        set_err(ebuf, err_cap, msg);
        fail_cleanup(h);
        return ENCODE_ERR_ENCODE_FAILED;
    }
    int rc = drain_video_packets(h, ebuf, err_cap);
    if (rc != ENCODE_OK) {
        fail_cleanup(h);
        return rc;
    }

    if (h->has_audio && h->actx) {
        if (h->audio_samples_encoded == 0 && h->audio_pending_len == 0) {
            set_err(ebuf, err_cap, "cannot finish audio-enabled MP4 export with 0 encoded audio samples");
            fail_cleanup(h);
            return ENCODE_ERR_ENCODE_FAILED;
        }
        if (h->audio_pending_len > 0) {
            int rem_frames = (int)(h->audio_pending_len / 2);
            int padded = h->audio_supports_small_last ? rem_frames : h->audio_frame_size;
            rc = send_audio_chunk(h, h->audio_pending, h->audio_pending_len, padded, ebuf, err_cap);
            if (rc != ENCODE_OK) {
                fail_cleanup(h);
                return rc;
            }
            h->audio_pending_len = 0;
        }
        ret = avcodec_send_frame(h->actx, NULL);
        if (ret < 0) {
            format_av_err(ret, avmsg, sizeof(avmsg));
            snprintf(msg, sizeof(msg), "AAC encoder send_eof failed: %s", avmsg);
            set_err(ebuf, err_cap, msg);
            fail_cleanup(h);
            return ENCODE_ERR_ENCODE_FAILED;
        }
        rc = drain_audio_packets(h, ebuf, err_cap);
        if (rc != ENCODE_OK) {
            fail_cleanup(h);
            return rc;
        }
    }

    // Verify parent directory has not been swapped BEFORE `av_write_trailer`,
    // because `movflags=faststart` re-opens `temp_path` by path during trailer rewrite.
    rc = verify_export_parent_unchanged(h->is_project_root, h->root_dir, h->parent_dir, ebuf, err_cap, out_errno);
    if (rc != ENCODE_OK) {
        fail_cleanup(h);
        return rc;
    }
    zonda_file_id pre_parent_st;
    if (zonda_lstat_utf8(h->parent_dir, &pre_parent_st) != 0 ||
        pre_parent_st.is_symlink ||
        pre_parent_st.dev != h->parent_dev ||
        pre_parent_st.ino != h->parent_ino) {
        set_err(ebuf, err_cap, h->parent_dir);
        fail_cleanup(h);
        return ENCODE_ERR_PATH_TRAVERSAL;
    }

    ret = av_write_trailer(h->octx);
    if (ret < 0) {
        format_av_err(ret, avmsg, sizeof(avmsg));
        snprintf(msg, sizeof(msg), "failed to write MP4 trailer: %s", avmsg);
        set_err(ebuf, err_cap, msg);
        fail_cleanup(h);
        return ENCODE_ERR_ENCODE_FAILED;
    }

    // Flush and close AVIO explicitly so late write/ENOSPC errors never publish a truncated MP4.
    if (h->octx && h->octx->pb && !(h->octx->oformat->flags & AVFMT_NOFILE)) {
        int close_ret = avio_closep(&h->octx->pb);
        if (close_ret < 0) {
            format_av_err(close_ret, avmsg, sizeof(avmsg));
            snprintf(msg, sizeof(msg), "failed to flush MP4 output: %s", avmsg);
            set_err(ebuf, err_cap, msg);
            fail_cleanup(h);
            return ENCODE_ERR_ENCODE_FAILED;
        }
    }
    close_mux_only(h);

    // Sync staged MP4 to stable storage before atomic rename.
    {
#if defined(_WIN32)
        wchar_t *wt = zonda_utf8_to_wide(h->temp_path);
        if (!wt) { *out_errno = errno ? errno : ENOMEM; set_err(ebuf, err_cap, h->temp_path); fail_cleanup(h); return ENCODE_ERR_IO; }
        HANDLE sh = CreateFileW(wt, GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT, NULL);
        DWORD open_err = (sh == INVALID_HANDLE_VALUE) ? GetLastError() : 0;
        free(wt);
        if (sh == INVALID_HANDLE_VALUE) { *out_errno = zonda_win32_err_to_errno(open_err); set_err(ebuf, err_cap, h->temp_path); fail_cleanup(h); return ENCODE_ERR_IO; }
        BY_HANDLE_FILE_INFORMATION fi;
        BOOL got_fi = GetFileInformationByHandle(sh, &fi);
        DWORD fi_err = got_fi ? 0 : GetLastError();
        if (!got_fi) { CloseHandle(sh); *out_errno = zonda_win32_err_to_errno(fi_err); set_err(ebuf, err_cap, h->temp_path); fail_cleanup(h); return ENCODE_ERR_IO; }
        if ((fi.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0) { CloseHandle(sh); set_err(ebuf, err_cap, h->temp_path); fail_cleanup(h); return ENCODE_ERR_PATH_TRAVERSAL; }
        BOOL flushed = FlushFileBuffers(sh);
        DWORD flush_err = flushed ? 0 : GetLastError();
        CloseHandle(sh);
        if (!flushed) { *out_errno = zonda_win32_err_to_errno(flush_err); set_err(ebuf, err_cap, h->temp_path); fail_cleanup(h); return ENCODE_ERR_IO; }
#else
        int sfd = open(h->temp_path, O_RDONLY | O_NOFOLLOW | O_CLOEXEC);
        int sync_rc = (sfd >= 0) ? fsync(sfd) : -1;
        int sync_err = errno;
        if (sfd >= 0) close(sfd);
        if (sync_rc != 0 && sync_err != EINVAL && sync_err != ENOTSUP && sync_err != ENOSYS) {
            *out_errno = sync_err; set_err(ebuf, err_cap, h->temp_path); fail_cleanup(h); return ENCODE_ERR_IO;
        }
#endif
    }

    rc = verify_export_parent_unchanged(h->is_project_root, h->root_dir, h->parent_dir, ebuf, err_cap, out_errno);
    if (rc != ENCODE_OK) {
        fail_cleanup(h);
        return rc;
    }

    zonda_file_id cur_parent_st;
    if (zonda_lstat_utf8(h->parent_dir, &cur_parent_st) != 0 ||
        cur_parent_st.is_symlink ||
        cur_parent_st.dev != h->parent_dev ||
        cur_parent_st.ino != h->parent_ino) {
        set_err(ebuf, err_cap, h->parent_dir);
        fail_cleanup(h);
        return ENCODE_ERR_PATH_TRAVERSAL;
    }

    rc = reject_symlink_or_dir(h->final_path, ebuf, err_cap, out_errno);
    if (rc != ENCODE_OK) {
        fail_cleanup(h);
        return rc;
    }

    if (zonda_rename_utf8(h->temp_path, h->final_path) != 0) {
        *out_errno = errno;
        set_err(ebuf, err_cap, h->final_path);
        fail_cleanup(h);
        return ENCODE_ERR_IO;
    }

    h->finalized = true;
    return ENCODE_OK;
}

void encode_destroy(uint64_t handle_raw) {
    EncodeHandle *h = (EncodeHandle *)(uintptr_t)handle_raw;
    free_handle(h);
}

static int64_t copy_str_out(const char *s, uint8_t *buf, size_t cap) {
    if (!s) return 0;
    size_t len = strlen(s);
    if (buf && cap > 0) {
        size_t n = (len < cap) ? len : cap;
        memcpy(buf, s, n);
    }
    return (int64_t)len;
}

int64_t encode_get_output_path(uint64_t handle_raw, uint8_t *buf, size_t cap) {
    EncodeHandle *h = (EncodeHandle *)(uintptr_t)handle_raw;
    return h ? copy_str_out(h->final_path, buf, cap) : 0;
}

int64_t encode_get_encoder_name(uint64_t handle_raw, uint8_t *buf, size_t cap) {
    EncodeHandle *h = (EncodeHandle *)(uintptr_t)handle_raw;
    return h ? copy_str_out(h->encoder_name, buf, cap) : 0;
}

int64_t encode_get_audio_encoder_name(uint64_t handle_raw, uint8_t *buf, size_t cap) {
    EncodeHandle *h = (EncodeHandle *)(uintptr_t)handle_raw;
    return (h && h->has_audio) ? copy_str_out(h->audio_encoder_name, buf, cap) : 0;
}

uint64_t encode_get_audio_samples_encoded(uint64_t handle_raw) {
    EncodeHandle *h = (EncodeHandle *)(uintptr_t)handle_raw;
    return h ? h->audio_samples_encoded : 0;
}
