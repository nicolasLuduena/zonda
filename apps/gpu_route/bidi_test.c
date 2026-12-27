// Right-to-left and mixed-direction text in the Linux window host, checked in the rendered pixels
// and against ui_text_measure: run by host_tests.blood.
#include "ui_linux.h"
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define W 460u
#define H 60u
#define X 20.0f
#define CHECK(x, ...) do { if (!(x)) { failed++; fprintf(stderr, "FAILED line %d: %s: ", __LINE__, #x); fprintf(stderr, __VA_ARGS__); fputc('\n', stderr); } } while (0)

static int failed;
static uint8_t px[W * H * 4];
static uint8_t px_ref[W * H * 4];

typedef struct { UiGpu *g; uint32_t w, h; } Win;
typedef struct { int left, right, top, bottom, count; } Ink;

static Win open_win(void) {
    Win w = { .g = ui_gpu_create(NULL, W, H, 1.0f), .w = W, .h = H };
    if (!w.g) { fprintf(stderr, "no GPU\n"); exit(2); }
    static const char sans[] = "apps/kit/fonts/InstrumentSans-Regular.ttf";
    if (!ui_gpu_register_face(w.g, 16, (const uint8_t *)sans, sizeof(sans) - 1, 0)) {
        fprintf(stderr, "no window font\n");
        exit(2);
    }
    return w;
}

static float wide(Win w, const char *s, float pt) {
    return ui_text_measure(ui_gpu_text(w.g), 1.0f, (const uint8_t *)s, strlen(s), pt, 16, NULL, 0);
}

static void draw_at(Win w, const char *s, float pt, float x0, uint8_t *dst) {
    float bg = 0.01f;
    QuadInst q = { .rect = { 0, 0, W, H }, .fill = { (_Float16)bg, (_Float16)bg, (_Float16)bg, 1 } };
    TextRun t = {
        .rect = { x0, 5, W - x0, pt * 1.4f },
        .byte_len = (uint32_t)strlen(s),
        .size_milli = (uint16_t)(pt * 16),
        .face = 16,
        .align = UI_RUN_ON_DARK,
    };
    memset(t.rgba, 235, 3);
    t.rgba[3] = 255;
    for (int i = 0; i < 2; i++) {
        ui_gpu_render(w.g, &q, 1, &t, 1, (const uint8_t *)s, strlen(s), NULL, 0, NULL, 0, NULL, 0, 0);
    }
    if (ui_gpu_read_pixels(w.g, dst, (uint64_t)w.w * w.h * 4) != (uint64_t)w.w * w.h * 4) {
        fprintf(stderr, "no pixels\n");
        exit(2);
    }
}

static void draw_into(Win w, const char *s, float pt, uint8_t *dst) {
    draw_at(w, s, pt, X, dst);
}

static Ink ink_in(const uint8_t *buf, Win w, int from, int to) {
    Ink k = { .left = 1 << 20, .right = -1, .top = 1 << 20, .bottom = -1 };
    const uint8_t *bg = buf + (w.w * w.h - 1) * 4;
    int x0 = from < 0 ? 0 : from;
    int x1 = to > (int)w.w ? (int)w.w : to;
    for (int y = 0; y < (int)w.h; y++) {
        for (int x = x0; x < x1; x++) {
            const uint8_t *p = buf + (y * (int)w.w + x) * 4;
            if (abs(p[0] - bg[0]) < 12 && abs(p[1] - bg[1]) < 12 && abs(p[2] - bg[2]) < 12) continue;
            k.count++;
            if (x < k.left) k.left = x;
            if (x > k.right) k.right = x;
            if (y < k.top) k.top = y;
            if (y > k.bottom) k.bottom = y;
        }
    }
    return k;
}

// L1 pixel difference between a vertical strip [x0, x0 + span) in a and [x1, x1 + span) in b.
static double strip_diff(const uint8_t *a, int xa, const uint8_t *b, int xb, int span, Win w) {
    if (span <= 0) return 1e9;
    double sum = 0.0;
    long n = 0;
    for (int y = 0; y < (int)w.h; y++) {
        for (int dx = 0; dx < span; dx++) {
            int pa = xa + dx, pb = xb + dx;
            if (pa < 0 || pa >= (int)w.w || pb < 0 || pb >= (int)w.w) continue;
            const uint8_t *ca = a + (y * (int)w.w + pa) * 4;
            const uint8_t *cb = b + (y * (int)w.w + pb) * 4;
            sum += abs(ca[0] - cb[0]) + abs(ca[1] - cb[1]) + abs(ca[2] - cb[2]);
            n += 3;
        }
    }
    return n > 0 ? sum / (double)n : 1e9;
}

// Best horizontal match (allowing +-1 px subpixel rounding) of ref's drawn strip inside dst[lo..hi].
static double best_strip_diff(const uint8_t *dst, int dst_x, const uint8_t *ref, int ref_x, int span, Win w) {
    double best = 1e9;
    for (int off = -2; off <= 2; off++) {
        double d = strip_diff(dst, dst_x + off, ref, ref_x, span, w);
        if (d < best) best = d;
    }
    return best;
}

static void check_measured_matches_drawn(Win w, const char *s, float pt) {
    float mw = wide(w, s, pt);
    CHECK(mw > pt * 0.5f, "'%s': measured width %g too small", s, mw);
    draw_into(w, s, pt, px);
    Ink k = ink_in(px, w, 0, (int)w.w);
    CHECK(k.count > 20, "'%s': drew only %d pixels", s, k.count);
    CHECK(k.left >= (int)X - 3 && k.right <= (int)ceilf(X + mw) + 3,
          "'%s': ink x=%d..%d outside measured [%g, %g]", s, k.left, k.right, X, X + mw);
}

static void check_mixed_ltr_rtl(Win w, float pt) {
    // "hi שלום": visually [hi ] on the left, [שלום] (drawn RTL: ם ו ל ש) on the right.
    float w_hi = wide(w, "hi ", pt);
    float w_heb = wide(w, "שלום", pt);
    float w_mix = wide(w, "hi שלום", pt);
    CHECK(fabsf(w_mix - (w_hi + w_heb)) < 1.5f, "hi שלום width %g != %g + %g", w_mix, w_hi, w_heb);

    draw_into(w, "hi שלום", pt, px);
    draw_at(w, "שלום", pt, X + w_hi, px_ref);
    int heb_span = (int)floorf(w_heb);
    int heb_x = (int)floorf(X + w_hi);
    double diff_rtl = best_strip_diff(px, heb_x, px_ref, heb_x, heb_span, w);

    // Compare against backwards Hebrew "םולש" (drawn RTL -> looks like ש ל ו ם left-to-right).
    draw_at(w, "םולש", pt, X + w_hi, px_ref);
    double diff_back = best_strip_diff(px, heb_x, px_ref, heb_x, heb_span, w);
    CHECK(diff_rtl < 2.0 && diff_rtl < diff_back * 0.25,
          "hi שלום: Hebrew run not RTL (diff_rtl=%g, diff_backwards=%g)", diff_rtl, diff_back);
}

static void check_rtl_digits_and_latin(Win w, float pt) {
    // "שלום 123": visually [123] (LTR: 1 2 3) on the left, [ שלום] (RTL) on the right.
    float w_num = wide(w, "123", pt);
    float w_mix = wide(w, "שלום 123", pt);
    CHECK(w_mix > w_num + pt, "שלום 123 width %g too small", w_mix);

    draw_into(w, "שלום 123", pt, px);
    draw_into(w, "123", pt, px_ref);
    int num_span = (int)floorf(w_num);
    double diff_123 = best_strip_diff(px, (int)X, px_ref, (int)X, num_span, w);
    draw_into(w, "321", pt, px_ref);
    double diff_321 = best_strip_diff(px, (int)X, px_ref, (int)X, num_span, w);
    CHECK(diff_123 < 4.0 && diff_123 < diff_321 * 0.4,
          "שלום 123: digits not LTR on left (diff_123=%g, diff_321=%g)", diff_123, diff_321);

    // "שלום hello": visually [hello] (LTR) on the left, [ שלום] (RTL) on the right.
    float w_en = wide(w, "hello", pt);
    draw_into(w, "שלום hello", pt, px);
    draw_into(w, "hello", pt, px_ref);
    int en_span = (int)floorf(w_en);
    double diff_hello = best_strip_diff(px, (int)X, px_ref, (int)X, en_span, w);
    draw_into(w, "olleh", pt, px_ref);
    double diff_olleh = best_strip_diff(px, (int)X, px_ref, (int)X, en_span, w);
    CHECK(diff_hello < 4.0 && diff_hello < diff_olleh * 0.4,
          "שלום hello: Latin run not LTR on left (diff_hello=%g, diff_olleh=%g)", diff_hello, diff_olleh);
}

static void check_arabic_and_digits(Win w, float pt) {
    // "مرحبا 123": visually [123] (LTR) on the left, [ مرحبا] (joined RTL Arabic) on the right.
    check_measured_matches_drawn(w, "مرحبا بالعالم", pt);
    check_measured_matches_drawn(w, "مرحبا 123", pt);

    float w_num = wide(w, "123", pt);
    draw_into(w, "مرحبا 123", pt, px);
    draw_into(w, "123", pt, px_ref);
    int num_span = (int)floorf(w_num);
    double diff_123 = best_strip_diff(px, (int)X, px_ref, (int)X, num_span, w);
    draw_into(w, "321", pt, px_ref);
    double diff_321 = best_strip_diff(px, (int)X, px_ref, (int)X, num_span, w);
    CHECK(diff_123 < 4.0 && diff_123 < diff_321 * 0.4,
          "مرحبا 123: digits not LTR on left (diff_123=%g, diff_321=%g)", diff_123, diff_321);
}

int main(void) {
    Win w = open_win();
    float pt = 18.0f;
    check_measured_matches_drawn(w, "Hello world", pt);
    check_measured_matches_drawn(w, "שלום עולם", pt);
    check_mixed_ltr_rtl(w, pt);
    check_rtl_digits_and_latin(w, pt);
    check_arabic_and_digits(w, pt);
    ui_gpu_destroy(w.g);
    return failed != 0;
}
