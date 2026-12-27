// desk-capture: Wayland screencopy tool for screenshots, recording, frame timestamps, and flash detection.
//
// Modes:
//   shot OUT.png [--region X,Y,W,H] [--cursor]
//   watch [--frames-out PATH.jsonl] [--raw-stdout] [--region X,Y,W,H] [--damage] [--duration SEC] [--fps N] [--cursor]
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <math.h>
#include <png.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>
#include <wayland-client.h>

#include "wlr-screencopy-unstable-v1-client-protocol.h"

static volatile sig_atomic_t running = 1;
static void on_sig(int s) { (void)s; running = 0; }

static void install_signal_handlers(void) {
    struct sigaction sa;
    memset(&sa, 0, sizeof sa);
    sa.sa_handler = on_sig;
    sigemptyset(&sa.sa_mask);
    sa.sa_flags = 0; // no SA_RESTART so blocking stdout write() exits cleanly on SIGTERM/SIGINT
    sigaction(SIGTERM, &sa, NULL);
    sigaction(SIGINT, &sa, NULL);
    signal(SIGPIPE, SIG_IGN);
}

static void write_all_running(int fd, const uint8_t *buf, size_t need) {
    size_t off = 0;
    while (running && off < need) {
        ssize_t w = write(fd, buf + off, need - off);
        if (w <= 0) { running = 0; break; }
        off += (size_t)w;
    }
}

struct ShmBuf {
    struct wl_buffer *wl_buf;
    void *data;
    size_t size;
    uint32_t fmt, w, h, stride;
};

struct FrameState {
    uint32_t fmt, w, h, stride, flags;
    int have_shm;
    int buffer_done;
    int done;
    int failed;
    uint64_t ready_ns;
    struct ShmBuf *buf;
};

struct Cap {
    struct wl_display *dpy;
    struct wl_shm *shm;
    struct wl_output *output;
    struct zwlr_screencopy_manager_v1 *mgr;
    struct ShmBuf cache;
    int has_region;
    int rx, ry, rw, rh;
    int overlay_cursor;
};

#ifndef DESK_CAPTURE_NO_MAIN
static uint64_t mono_ns(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}

static void shm_free(struct ShmBuf *b) {
    if (b->wl_buf) wl_buffer_destroy(b->wl_buf);
    if (b->data && b->data != MAP_FAILED) munmap(b->data, b->size);
    memset(b, 0, sizeof *b);
}

static int shm_ensure(struct wl_shm *shm, struct ShmBuf *b, uint32_t fmt, uint32_t w, uint32_t h, uint32_t stride) {
    if (b->wl_buf && b->fmt == fmt && b->w == w && b->h == h && b->stride == stride) return 0;
    shm_free(b);
    size_t sz = (size_t)stride * h;
    int fd = memfd_create("desk-cap", MFD_CLOEXEC);
    if (fd < 0) return -1;
    if (ftruncate(fd, (off_t)sz) < 0) { close(fd); return -1; }
    void *mem = mmap(NULL, sz, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    if (mem == MAP_FAILED) { close(fd); return -1; }
    struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, (int32_t)sz);
    close(fd);
    if (!pool) { munmap(mem, sz); return -1; }
    b->wl_buf = wl_shm_pool_create_buffer(pool, 0, (int32_t)w, (int32_t)h, (int32_t)stride, fmt);
    wl_shm_pool_destroy(pool);
    if (!b->wl_buf) { munmap(mem, sz); return -1; }
    b->data = mem;
    b->size = sz;
    b->fmt = fmt;
    b->w = w;
    b->h = h;
    b->stride = stride;
    return 0;
}

static void on_buffer(void *d, struct zwlr_screencopy_frame_v1 *f,
                      uint32_t fmt, uint32_t w, uint32_t h, uint32_t stride) {
    (void)f;
    struct FrameState *fs = d;
    if (!fs->have_shm || fmt == WL_SHM_FORMAT_XRGB8888 || fmt == WL_SHM_FORMAT_ARGB8888) {
        fs->fmt = fmt;
        fs->w = w;
        fs->h = h;
        fs->stride = stride;
        fs->have_shm = 1;
    }
}

static void on_flags(void *d, struct zwlr_screencopy_frame_v1 *f, uint32_t flags) {
    (void)f;
    ((struct FrameState *)d)->flags = flags;
}

static void on_ready(void *d, struct zwlr_screencopy_frame_v1 *f,
                     uint32_t sec_hi, uint32_t sec_lo, uint32_t nsec) {
    (void)f;
    struct FrameState *fs = d;
    uint64_t sec = ((uint64_t)sec_hi << 32) | (uint64_t)sec_lo;
    fs->ready_ns = sec * 1000000000ULL + (uint64_t)nsec;
    fs->done = 1;
}

static void on_failed(void *d, struct zwlr_screencopy_frame_v1 *f) {
    (void)f;
    struct FrameState *fs = d;
    fs->failed = 1;
    fs->done = 1;
}

static void on_damage(void *d, struct zwlr_screencopy_frame_v1 *f,
                      uint32_t x, uint32_t y, uint32_t w, uint32_t h) {
    (void)d; (void)f; (void)x; (void)y; (void)w; (void)h;
}

static void on_dmabuf(void *d, struct zwlr_screencopy_frame_v1 *f,
                      uint32_t fmt, uint32_t w, uint32_t h) {
    (void)d; (void)f; (void)fmt; (void)w; (void)h;
}

static void on_buffer_done(void *d, struct zwlr_screencopy_frame_v1 *f) {
    (void)f;
    ((struct FrameState *)d)->buffer_done = 1;
}

static const struct zwlr_screencopy_frame_v1_listener frame_l = {
    .buffer = on_buffer,
    .flags = on_flags,
    .ready = on_ready,
    .failed = on_failed,
    .damage = on_damage,
    .linux_dmabuf = on_dmabuf,
    .buffer_done = on_buffer_done,
};

static void reg_global(void *d, struct wl_registry *r, uint32_t name, const char *iface, uint32_t ver) {
    struct Cap *c = d;
    if (strcmp(iface, wl_shm_interface.name) == 0 && !c->shm) {
        c->shm = wl_registry_bind(r, name, &wl_shm_interface, 1);
    } else if (strcmp(iface, wl_output_interface.name) == 0 && !c->output) {
        c->output = wl_registry_bind(r, name, &wl_output_interface, ver < 4 ? ver : 4);
    } else if (strcmp(iface, zwlr_screencopy_manager_v1_interface.name) == 0 && !c->mgr) {
        c->mgr = wl_registry_bind(r, name, &zwlr_screencopy_manager_v1_interface, ver < 3 ? ver : 3);
    }
}
static void reg_rem(void *d, struct wl_registry *r, uint32_t n) { (void)d; (void)r; (void)n; }
static const struct wl_registry_listener reg_l = { reg_global, reg_rem };

static int grab_frame(struct Cap *c, int with_damage, struct FrameState *out) {
    memset(out, 0, sizeof *out);
    struct zwlr_screencopy_frame_v1 *f = c->has_region
        ? zwlr_screencopy_manager_v1_capture_output_region(c->mgr, c->overlay_cursor, c->output, c->rx, c->ry, c->rw, c->rh)
        : zwlr_screencopy_manager_v1_capture_output(c->mgr, c->overlay_cursor, c->output);
    if (!f) return -1;
    zwlr_screencopy_frame_v1_add_listener(f, &frame_l, out);

    while (!out->buffer_done && !out->done && running) {
        if (wl_display_dispatch(c->dpy) < 0) { zwlr_screencopy_frame_v1_destroy(f); return -1; }
    }
    if (!running || out->failed || !out->have_shm) {
        zwlr_screencopy_frame_v1_destroy(f);
        return -1;
    }
    if (shm_ensure(c->shm, &c->cache, out->fmt, out->w, out->h, out->stride) != 0) {
        zwlr_screencopy_frame_v1_destroy(f);
        return -1;
    }
    out->buf = &c->cache;
    if (with_damage) zwlr_screencopy_frame_v1_copy_with_damage(f, c->cache.wl_buf);
    else zwlr_screencopy_frame_v1_copy(f, c->cache.wl_buf);

    while (!out->done && running) {
        if (wl_display_dispatch(c->dpy) < 0) { zwlr_screencopy_frame_v1_destroy(f); return -1; }
    }
    zwlr_screencopy_frame_v1_destroy(f);
    return (out->done && !out->failed) ? 0 : -1;
}
#endif

static void convert_to_rgb24(const struct FrameState *fs, uint8_t *dst) {
    const uint8_t *src = fs->buf->data;
    int y_inv = (fs->flags & ZWLR_SCREENCOPY_FRAME_V1_FLAGS_Y_INVERT) != 0;
    int is_bgr = (fs->fmt == WL_SHM_FORMAT_XRGB8888 || fs->fmt == WL_SHM_FORMAT_ARGB8888);
    int is_rgb = (fs->fmt == WL_SHM_FORMAT_XBGR8888 || fs->fmt == WL_SHM_FORMAT_ABGR8888);

    for (uint32_t y = 0; y < fs->h; y++) {
        uint32_t sy = y_inv ? (fs->h - 1 - y) : y;
        const uint8_t *row = src + (size_t)sy * fs->stride;
        uint8_t *out = dst + (size_t)y * fs->w * 3;
        if (is_bgr) {
            for (uint32_t x = 0; x < fs->w; x++) {
                out[3 * x + 0] = row[4 * x + 2];
                out[3 * x + 1] = row[4 * x + 1];
                out[3 * x + 2] = row[4 * x + 0];
            }
        } else if (is_rgb) {
            for (uint32_t x = 0; x < fs->w; x++) {
                out[3 * x + 0] = row[4 * x + 0];
                out[3 * x + 1] = row[4 * x + 1];
                out[3 * x + 2] = row[4 * x + 2];
            }
        } else {
            for (uint32_t x = 0; x < fs->w; x++) {
                out[3 * x + 0] = row[4 * x + 2];
                out[3 * x + 1] = row[4 * x + 1];
                out[3 * x + 2] = row[4 * x + 0];
            }
        }
    }
}

#ifndef DESK_CAPTURE_NO_MAIN
static int write_png(const char *path, const uint8_t *rgb, uint32_t w, uint32_t h) {
    FILE *fp = fopen(path, "wb");
    if (!fp) return -1;
    png_structp png = png_create_write_struct(PNG_LIBPNG_VER_STRING, NULL, NULL, NULL);
    png_infop info = png ? png_create_info_struct(png) : NULL;
    if (!png || !info || setjmp(png_jmpbuf(png))) {
        if (png) png_destroy_write_struct(&png, info ? &info : NULL);
        fclose(fp);
        return -1;
    }
    png_init_io(png, fp);
    png_set_IHDR(png, info, w, h, 8, PNG_COLOR_TYPE_RGB, PNG_INTERLACE_NONE,
                 PNG_COMPRESSION_TYPE_DEFAULT, PNG_FILTER_TYPE_DEFAULT);
    png_set_compression_level(png, 3);
    png_write_info(png, info);
    for (uint32_t y = 0; y < h; y++) {
        png_write_row(png, (png_const_bytep)(rgb + (size_t)y * w * 3));
    }
    png_write_end(png, NULL);
    png_destroy_write_struct(&png, &info);
    fclose(fp);
    return 0;
}
#endif

static void frame_stats(const uint8_t *rgb, const uint8_t *prev, uint32_t w, uint32_t h,
                        double *out_luma, double *out_changed) {
    // Stride-sample by 2 for speed (still >200k pixels at 1080p)
    uint64_t luma_sum = 0;
    uint64_t changed = 0;
    uint64_t samples = 0;
    for (uint32_t y = 0; y < h; y += 2) {
        const uint8_t *row = rgb + (size_t)y * w * 3;
        const uint8_t *prow = prev ? (prev + (size_t)y * w * 3) : NULL;
        for (uint32_t x = 0; x < w; x += 2) {
            int r = row[3 * x + 0], g = row[3 * x + 1], b = row[3 * x + 2];
            luma_sum += (uint64_t)(r * 299 + g * 587 + b * 114);
            if (prow) {
                int dr = abs(r - prow[3 * x + 0]);
                int dg = abs(g - prow[3 * x + 1]);
                int db = abs(b - prow[3 * x + 2]);
                if (dr > 4 || dg > 4 || db > 4) changed++;
            }
            samples++;
        }
    }
    *out_luma = samples ? ((double)luma_sum / (1000.0 * samples)) : 0.0;
    *out_changed = (prev && samples) ? ((double)changed / (double)samples) : 0.0;
}

struct WatchRawState {
    uint8_t *rgb;
    uint8_t *prev;
    size_t cap;
    uint32_t prev_w;
    uint32_t prev_h;
    int have_prev;
};

static void watch_raw_state_free(struct WatchRawState *st) {
    free(st->rgb);
    free(st->prev);
    memset(st, 0, sizeof *st);
}

static int frame_buf_valid(const struct FrameState *fs) {
    if (!fs || !fs->buf || !fs->buf->data) return 0;
    size_t w = fs->w;
    size_t h = fs->h;
    size_t stride = fs->stride;
    if (w == 0 || h == 0) return 0;
    if (w > SIZE_MAX / 4) return 0;
    size_t min_stride = w * 4;
    if (stride < min_stride) return 0;
    if (h > SIZE_MAX / stride) return 0;
    if (h * stride > fs->buf->size) return 0;
    return 1;
}

static int watch_raw_frame_step(struct WatchRawState *st, const struct FrameState *fs,
                                uint64_t *prev_ns, double *out_luma, double *out_changed) {
    if (!frame_buf_valid(fs)) {
        fprintf(stderr, "desk-capture: invalid frame buffer or dimensions (%ux%u, stride=%u)\n",
                fs ? fs->w : 0, fs ? fs->h : 0, fs ? fs->stride : 0);
        return -1;
    }
    if ((size_t)fs->w > SIZE_MAX / 3 / (size_t)fs->h) {
        fprintf(stderr, "desk-capture: invalid frame dimensions %ux%u\n", fs->w, fs->h);
        return -1;
    }
    size_t need = (size_t)fs->w * (size_t)fs->h * 3;
    if (need != st->cap) {
        free(st->rgb);
        free(st->prev);
        st->rgb = malloc(need);
        st->prev = malloc(need);
        if (!st->rgb || !st->prev) {
            fprintf(stderr, "desk-capture: out of memory allocating %zu bytes\n", need);
            watch_raw_state_free(st);
            return -1;
        }
        st->cap = need;
        st->have_prev = 0;
        *prev_ns = 0;
    } else if (fs->w != st->prev_w || fs->h != st->prev_h) {
        st->have_prev = 0;
        *prev_ns = 0;
    }
    convert_to_rgb24(fs, st->rgb);
    frame_stats(st->rgb, st->have_prev ? st->prev : NULL, fs->w, fs->h, out_luma, out_changed);
    memcpy(st->prev, st->rgb, need);
    st->prev_w = fs->w;
    st->prev_h = fs->h;
    st->have_prev = 1;
    return 0;
}

#ifndef DESK_CAPTURE_NO_MAIN
static void shm_luma_fast(const struct FrameState *fs, double *out_luma) {
    const uint8_t *src = fs->buf->data;
    int is_bgr = (fs->fmt == WL_SHM_FORMAT_XRGB8888 || fs->fmt == WL_SHM_FORMAT_ARGB8888);
    uint64_t luma_sum = 0;
    uint64_t samples = 0;
    for (uint32_t y = 0; y < fs->h; y += 4) {
        const uint8_t *row = src + (size_t)y * fs->stride;
        for (uint32_t x = 0; x < fs->w; x += 4) {
            int r = is_bgr ? row[4 * x + 2] : row[4 * x + 0];
            int g = row[4 * x + 1];
            int b = is_bgr ? row[4 * x + 0] : row[4 * x + 2];
            luma_sum += (uint64_t)(r * 299 + g * 587 + b * 114);
            samples++;
        }
    }
    *out_luma = samples ? ((double)luma_sum / (1000.0 * samples)) : 0.0;
}

static int parse_region(const char *s, struct Cap *c) {
    if (sscanf(s, "%d,%d,%d,%d", &c->rx, &c->ry, &c->rw, &c->rh) != 4) return -1;
    if (c->rw <= 0 || c->rh <= 0) return -1;
    c->has_region = 1;
    return 0;
}

int main(int argc, char **argv) {
    if (argc < 2) {
        fprintf(stderr, "usage: desk-capture shot OUT.png [--region X,Y,W,H] [--cursor]\n"
                        "       desk-capture watch [--frames-out PATH] [--raw-stdout] [--damage] [--fps N] [--duration SEC] [--region X,Y,W,H] [--cursor]\n");
        return 2;
    }
    install_signal_handlers();

    const char *mode = argv[1];
    const char *shot_out = NULL;
    const char *frames_out = NULL;
    int raw_stdout = 0;
    int use_damage = 0;
    int fps = 0;
    double duration = 0.0;

    struct Cap cap;
    memset(&cap, 0, sizeof cap);

    int start_i = 2;
    if (strcmp(mode, "shot") == 0) {
        if (argc < 3) { fprintf(stderr, "desk-capture shot: missing OUT.png\n"); return 2; }
        shot_out = argv[2];
        start_i = 3;
    }
    for (int i = start_i; i < argc; i++) {
        if (strcmp(argv[i], "--region") == 0 && i + 1 < argc) {
            if (parse_region(argv[++i], &cap) != 0) { fprintf(stderr, "bad --region\n"); return 2; }
        } else if (strcmp(argv[i], "--cursor") == 0) {
            cap.overlay_cursor = 1;
        } else if (strcmp(argv[i], "--frames-out") == 0 && i + 1 < argc) {
            frames_out = argv[++i];
        } else if (strcmp(argv[i], "--raw-stdout") == 0) {
            raw_stdout = 1;
        } else if (strcmp(argv[i], "--damage") == 0) {
            use_damage = 1;
        } else if (strcmp(argv[i], "--fps") == 0 && i + 1 < argc) {
            fps = atoi(argv[++i]);
        } else if (strcmp(argv[i], "--duration") == 0 && i + 1 < argc) {
            duration = atof(argv[++i]);
        }
    }

    cap.dpy = wl_display_connect(NULL);
    if (!cap.dpy) { fprintf(stderr, "desk-capture: wl_display_connect failed\n"); return 1; }
    struct wl_registry *reg = wl_display_get_registry(cap.dpy);
    wl_registry_add_listener(reg, &reg_l, &cap);
    wl_display_roundtrip(cap.dpy);
    if (!cap.shm || !cap.output || !cap.mgr) {
        fprintf(stderr, "desk-capture: missing shm/output/screencopy globals\n");
        return 1;
    }

    if (strcmp(mode, "shot") == 0) {
        struct FrameState fs;
        if (grab_frame(&cap, 0, &fs) != 0) {
            fprintf(stderr, "desk-capture: frame grab failed\n");
            return 1;
        }
        if (!frame_buf_valid(&fs) || (size_t)fs.w > SIZE_MAX / 3 / (size_t)fs.h) {
            fprintf(stderr, "desk-capture: invalid frame buffer or dimensions (%ux%u, stride=%u)\n",
                    fs.w, fs.h, fs.stride);
            shm_free(&cap.cache);
            wl_display_disconnect(cap.dpy);
            return 1;
        }
        size_t nbytes = (size_t)fs.w * (size_t)fs.h * 3;
        uint8_t *rgb = malloc(nbytes);
        if (!rgb) return 1;
        convert_to_rgb24(&fs, rgb);
        int rc = write_png(shot_out, rgb, fs.w, fs.h);
        free(rgb);
        shm_free(&cap.cache);
        wl_display_disconnect(cap.dpy);
        if (rc != 0) { fprintf(stderr, "desk-capture: failed writing %s\n", shot_out); return 1; }
        return 0;
    }

    if (strcmp(mode, "watch") == 0) {
        FILE *flog = frames_out ? fopen(frames_out, "w") : NULL;
        if (frames_out && !flog) { perror("desk-capture: fopen frames-out"); return 1; }
        struct WatchRawState raw_st;
        memset(&raw_st, 0, sizeof raw_st);
        int watch_rc = 0;
        uint64_t prev_ns = 0;
        uint64_t idx = 0;
        uint64_t t0 = mono_ns();
        uint64_t period_ns = fps > 0 ? (1000000000ULL / (uint64_t)fps) : 0;

        while (running) {
            if (duration > 0.0 && (double)(mono_ns() - t0) / 1e9 >= duration) break;
            uint64_t step_start = mono_ns();
            struct FrameState fs;
            if (grab_frame(&cap, use_damage && idx > 0, &fs) != 0) break;
            double luma = 0.0, changed = 0.0;
            if (raw_stdout) {
                if (watch_raw_frame_step(&raw_st, &fs, &prev_ns, &luma, &changed) != 0) {
                    watch_rc = 1;
                    break;
                }
            } else {
                shm_luma_fast(&fs, &luma);
            }

            double dt_ms = prev_ns ? (double)(fs.ready_ns - prev_ns) / 1e6 : 0.0;
            prev_ns = fs.ready_ns;
            if (flog) {
                fprintf(flog, "{\"frame\":%llu,\"shown_ns\":%llu,\"dt_ms\":%.3f,\"w\":%u,\"h\":%u,\"mean_luma\":%.2f,\"changed\":%.6f}\n",
                        (unsigned long long)idx, (unsigned long long)fs.ready_ns, dt_ms, fs.w, fs.h, luma, changed);
                fflush(flog);
            }
            if (raw_stdout) {
                size_t need = (size_t)fs.w * (size_t)fs.h * 3;
                write_all_running(STDOUT_FILENO, raw_st.rgb, need);
            }
            idx++;
            if (period_ns > 0 && running) {
                uint64_t spent = mono_ns() - step_start;
                if (spent < period_ns) {
                    usleep((useconds_t)((period_ns - spent) / 1000ULL));
                }
            }
        }
        if (flog) fclose(flog);
        watch_raw_state_free(&raw_st);
        shm_free(&cap.cache);
        wl_display_disconnect(cap.dpy);
        return watch_rc;
    }

    fprintf(stderr, "desk-capture: unknown mode '%s'\n", mode);
    return 2;
}
#endif
