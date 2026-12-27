// Right-to-left and mixed-direction text in the Linux window host, checked in the rendered pixels
// and against ui_text_measure: run by host_tests.blood.
#include "ui_linux.h"
#include "../ui_bidi.h"
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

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

static void check_rtl_multi_scalar_emoji(Win w, float pt) {
    // Multi-scalar emojis (including VS16 + skin-tone sequences like ✌️🏽) inside RTL runs
    // must not split, duplicate glyphs, or inflate width.
    const char *emojis[] = {
        "👍🏽", "👨‍👩‍👧‍👦", "🏳️‍🌈", "👩‍❤️‍💋‍👨",
        "\xE2\x9C\x8C\xEF\xB8\x8F\xF0\x9F\x8F\xBD", // ✌️🏽
        "\xE2\x98\x9D\xEF\xB8\x8F\xF0\x9F\x8F\xBD", // ☝️🏽
        "\xE2\x9C\x8D\xEF\xB8\x8F\xF0\x9F\x8F\xBD", // ✍️🏽
    };
    for (size_t i = 0; i < sizeof(emojis) / sizeof(emojis[0]); i++) {
        char buf[128];
        snprintf(buf, sizeof(buf), "שלום %s עולם", emojis[i]);
        float w_full = wide(w, buf, pt);
        float w_parts = wide(w, "שלום ", pt) + wide(w, emojis[i], pt) + wide(w, " עולם", pt);
        CHECK(fabsf(w_full - w_parts) < 2.5f,
              "RTL multi-scalar emoji '%s': width %g != parts %g", emojis[i], w_full, w_parts);
        check_measured_matches_drawn(w, buf, pt);
    }
}

static void check_rtl_neutral_mirroring_and_subrun_boundary(Win w, float pt) {
    // RLM + ')' must shape RTL and mirror ')' to '('.
    draw_into(w, "\xE2\x80\x8F)", pt, px);
    draw_into(w, "(", pt, px_ref);
    int paren_span = (int)ceilf(wide(w, "(", pt)) + 2;
    double diff_open = best_strip_diff(px, (int)X, px_ref, (int)X, paren_span, w);
    draw_into(w, ")", pt, px_ref);
    double diff_close = best_strip_diff(px, (int)X, px_ref, (int)X, paren_span, w);
    CHECK(diff_open < 2.0 && diff_open < diff_close * 0.35,
          "RLM+')' not mirrored to '(' (diff_open=%g, diff_close=%g)", diff_open, diff_close);

    // Cross-sub-run missing glyph (U+E000) between Hebrew and Arabic must not bleed into Arabic.
    const char *pua = "שלום\xEE\x80\x80مرحبا";
    float w_pua = wide(w, pua, pt);
    float w_parts = wide(w, "שלום", pt) + wide(w, "\xEE\x80\x80", pt) + wide(w, "مرحبا", pt);
    CHECK(fabsf(w_pua - w_parts) < 3.0f,
          "PUA boundary bleed: width %g != parts %g", w_pua, w_parts);

    // U+08E4..=U+08FF (Arabic Extended-A combining marks) must classify as NSM, not AL, and not trigger RTL.
    CHECK(ui_bidi_class(0x08E3u) == UI_BIDI_NSM, "U+08E3 should be NSM");
    CHECK(ui_bidi_class(0x08E4u) == UI_BIDI_NSM, "U+08E4 should be NSM");
    CHECK(ui_bidi_class(0x08FFu) == UI_BIDI_NSM, "U+08FF should be NSM");
    const char *ext_a = "hi \xE0\xA3\xA4 123";
    CHECK(!ui_bidi_has_rtl((const uint8_t *)ext_a, (uint32_t)strlen(ext_a)),
          "U+08E4 should not trigger ui_bidi_has_rtl on LTR text");
    float w_ext = wide(w, ext_a, pt);
    CHECK(w_ext > wide(w, "hi", pt), "U+08E4 line width %g too small", w_ext);

    // >32 script switches inside one RTL run must not truncate or crash.
    char many[512];
    many[0] = '\0';
    for (int i = 0; i < 18; i++) strcat(many, "אب");
    float w_many = wide(w, many, pt);
    CHECK(w_many > 18.0f * pt * 0.5f, "36 script switches width %g too small", w_many);
}

static void check_wrapped_rtl_line_order(float pt) {
    // Wrapped RTL paragraph must keep line 0 = first logical word ("שלום"), line 1 = "עולם", line 2 = "בדיקה".
    const uint32_t WW = 160u, WH = 140u;
    UiGpu *g = ui_gpu_create(NULL, WW, WH, 1.0f);
    if (!g) { fprintf(stderr, "no GPU for wrapped test\n"); exit(2); }
    static const char sans[] = "apps/kit/fonts/InstrumentSans-Regular.ttf";
    if (!ui_gpu_register_face(g, 16, (const uint8_t *)sans, sizeof(sans) - 1, 0)) {
        fprintf(stderr, "no window font\n");
        exit(2);
    }
    uint8_t *wrapped = calloc((size_t)WW * WH * 4, 1);
    uint8_t *ref_buf = calloc((size_t)WW * WH * 4, 1);
    const char *para = "שלום עולם בדיקה";
    float w0 = ui_text_measure(ui_gpu_text(g), 1.0f, (const uint8_t *)"שלום", strlen("שלום"), pt, 16, NULL, 0);
    float w1 = ui_text_measure(ui_gpu_text(g), 1.0f, (const uint8_t *)"בדיקה", strlen("בדיקה"), pt, 16, NULL, 0);
    float box_w = fmaxf(w0, w1) + 12.0f;

    float bg = 0.01f;
    QuadInst q = { .rect = { 0, 0, (float)WW, (float)WH }, .fill = { (_Float16)bg, (_Float16)bg, (_Float16)bg, 1 } };
    TextRun tr = {
        .rect = { 10.0f, 8.0f, box_w, 110.0f },
        .byte_len = (uint32_t)strlen(para),
        .size_milli = (uint16_t)(pt * 16),
        .face = 16,
        .align = UI_RUN_ON_DARK,
    };
    memset(tr.rgba, 235, 3);
    tr.rgba[3] = 255;
    for (int i = 0; i < 2; i++) {
        ui_gpu_render(g, &q, 1, &tr, 1, (const uint8_t *)para, strlen(para), NULL, 0, NULL, 0, NULL, 0, 0);
    }
    (void)ui_gpu_read_pixels(g, wrapped, (uint64_t)WW * WH * 4);

    // Render single-word reference "שלום" and "בדיקה" in the same wrapped box (lands on line 0).
    const char *first_w = "שלום";
    TextRun tr_ref = tr;
    tr_ref.byte_len = (uint32_t)strlen(first_w);
    for (int i = 0; i < 2; i++) {
        ui_gpu_render(g, &q, 1, &tr_ref, 1, (const uint8_t *)first_w, strlen(first_w), NULL, 0, NULL, 0, NULL, 0, 0);
    }
    (void)ui_gpu_read_pixels(g, ref_buf, (uint64_t)WW * WH * 4);

    double diff_first = 0.0;
    long n_first = 0;
    for (uint32_t y = 8; y < 34; y++) {
        for (uint32_t x = 8; x < (uint32_t)ceilf(10.0f + box_w); x++) {
            const uint8_t *a = wrapped + (y * WW + x) * 4;
            const uint8_t *b = ref_buf + (y * WW + x) * 4;
            diff_first += abs(a[0] - b[0]) + abs(a[1] - b[1]) + abs(a[2] - b[2]);
            n_first += 3;
        }
    }
    diff_first /= (double)n_first;

    const char *last_w = "בדיקה";
    tr_ref.byte_len = (uint32_t)strlen(last_w);
    for (int i = 0; i < 2; i++) {
        ui_gpu_render(g, &q, 1, &tr_ref, 1, (const uint8_t *)last_w, strlen(last_w), NULL, 0, NULL, 0, NULL, 0, 0);
    }
    (void)ui_gpu_read_pixels(g, ref_buf, (uint64_t)WW * WH * 4);
    double diff_last = 0.0;
    long n_last = 0;
    for (uint32_t y = 8; y < 34; y++) {
        for (uint32_t x = 8; x < (uint32_t)ceilf(10.0f + box_w); x++) {
            const uint8_t *a = wrapped + (y * WW + x) * 4;
            const uint8_t *b = ref_buf + (y * WW + x) * 4;
            diff_last += abs(a[0] - b[0]) + abs(a[1] - b[1]) + abs(a[2] - b[2]);
            n_last += 3;
        }
    }
    diff_last /= (double)n_last;

    CHECK(diff_first < 1.5 && diff_first < diff_last * 0.25,
          "wrapped RTL line 0 should be 'שלום', not 'בדיקה' (diff_first=%g, diff_last=%g)", diff_first, diff_last);
    free(wrapped);
    free(ref_buf);
    ui_gpu_destroy(g);
}

static double now_ms(void) {
    struct timespec ts;
    timespec_get(&ts, TIME_UTC);
    return (double)ts.tv_sec * 1000.0 + (double)ts.tv_nsec / 1e6;
}

static void check_wrapped_rtl_linear_performance(float pt) {
    // 18 KB wrapped RTL paragraph and 18 KB unbreakable RTL word must wrap in linear time (not O(N^2)).
    const uint32_t WW = 420u, WH = 480u;
    UiGpu *g = ui_gpu_create(NULL, WW, WH, 1.0f);
    if (!g) { fprintf(stderr, "no GPU for wrapped perf test\n"); exit(2); }
    static const char sans[] = "apps/kit/fonts/InstrumentSans-Regular.ttf";
    if (!ui_gpu_register_face(g, 16, (const uint8_t *)sans, sizeof(sans) - 1, 0)) {
        fprintf(stderr, "no window font\n");
        exit(2);
    }
    const size_t cap = 18432u;
    char *words = malloc(cap + 64u);
    char *unbroken = malloc(cap + 64u);
    const char *phrase = "שלום עולם בדיקה ";
    const size_t plen = strlen(phrase);
    size_t wlen = 0;
    while (wlen + plen < cap) { memcpy(words + wlen, phrase, plen); wlen += plen; }
    words[wlen] = '\0';
    const char *word = "שלום";
    const size_t ulen_step = strlen(word);
    size_t ulen = 0;
    while (ulen + ulen_step < cap) { memcpy(unbroken + ulen, word, ulen_step); ulen += ulen_step; }
    unbroken[ulen] = '\0';

    float bg = 0.01f;
    QuadInst q = { .rect = { 0, 0, (float)WW, (float)WH }, .fill = { (_Float16)bg, (_Float16)bg, (_Float16)bg, 1 } };
    // Warm font/glyph atlas first so we measure wrapping + shaping work cleanly.
    TextRun warm = {
        .rect = { 10.0f, 8.0f, 380.0f, 440.0f },
        .byte_len = (uint32_t)plen,
        .size_milli = (uint16_t)(pt * 16),
        .face = 16,
        .align = UI_RUN_ON_DARK,
    };
    memset(warm.rgba, 235, 3);
    warm.rgba[3] = 255;
    ui_gpu_render(g, &q, 1, &warm, 1, (const uint8_t *)phrase, plen, NULL, 0, NULL, 0, NULL, 0, 0);

    TextRun tr_words = warm;
    tr_words.byte_len = (uint32_t)wlen;
    double t0 = now_ms();
    ui_gpu_render(g, &q, 1, &tr_words, 1, (const uint8_t *)words, wlen, NULL, 0, NULL, 0, NULL, 0, 0);
    double dt_words = now_ms() - t0;

    TextRun tr_unbroken = warm;
    tr_unbroken.byte_len = (uint32_t)ulen;
    double t1 = now_ms();
    ui_gpu_render(g, &q, 1, &tr_unbroken, 1, (const uint8_t *)unbroken, ulen, NULL, 0, NULL, 0, NULL, 0, 0);
    double dt_unbroken = now_ms() - t1;

    CHECK(dt_words < 25.0, "18 KB wrapped RTL paragraph too slow: %.2f ms (limit 25 ms)", dt_words);
    CHECK(dt_unbroken < 25.0, "18 KB unbreakable RTL word too slow: %.2f ms (limit 25 ms)", dt_unbroken);

    free(words);
    free(unbroken);
    ui_gpu_destroy(g);
}

static void check_wrapped_rtl_over_128b_token_single_line(float pt) {
    // A >128-byte token (e.g. diacritic-heavy word or URL) in an RTL paragraph must stay on 1 line
    // when the box is wide enough for the whole line (no premature break at 128 bytes).
    const uint32_t WW = 1280u, WH = 120u;
    UiGpu *g = ui_gpu_create(NULL, WW, WH, 1.0f);
    if (!g) { fprintf(stderr, "no GPU for >128B token test\n"); exit(2); }
    static const char sans[] = "apps/kit/fonts/InstrumentSans-Regular.ttf";
    if (!ui_gpu_register_face(g, 16, (const uint8_t *)sans, sizeof(sans) - 1, 0)) {
        fprintf(stderr, "no window font\n");
        exit(2);
    }
    char line[256];
    strcpy(line, "שלום ");
    // 132-byte ASCII URL token (> 128 bytes) that easily fits within 1240 px at 14 pt.
    for (int i = 0; i < 132; i++) {
        size_t cur = strlen(line);
        line[cur] = (i % 10 == 9) ? '/' : (char)('a' + (i % 26));
        line[cur + 1] = '\0';
    }
    strcat(line, " עולם");

    float small_pt = 12.0f;
    float full_w = ui_text_measure(ui_gpu_text(g), 1.0f, (const uint8_t *)line, strlen(line), small_pt, 16, NULL, 0);
    CHECK(full_w > 100.0f && full_w < 1200.0f, ">128B token line width %g unexpected", full_w);

    float bg = 0.01f;
    QuadInst q = { .rect = { 0, 0, (float)WW, (float)WH }, .fill = { (_Float16)bg, (_Float16)bg, (_Float16)bg, 1 } };
    // Box height 100 > small_pt * 2.2 triggers emit_wrapped; box width 1240 fits the full line on row 0.
    TextRun tr = {
        .rect = { 10.0f, 8.0f, 1240.0f, 100.0f },
        .byte_len = (uint32_t)strlen(line),
        .size_milli = (uint16_t)(small_pt * 16),
        .face = 16,
        .align = UI_RUN_ON_DARK,
    };
    memset(tr.rgba, 235, 3);
    tr.rgba[3] = 255;
    for (int i = 0; i < 2; i++) {
        ui_gpu_render(g, &q, 1, &tr, 1, (const uint8_t *)line, strlen(line), NULL, 0, NULL, 0, NULL, 0, 0);
    }
    uint8_t *buf = calloc((size_t)WW * WH * 4, 1);
    (void)ui_gpu_read_pixels(g, buf, (uint64_t)WW * WH * 4);
    Win ww = { .g = g, .w = WW, .h = WH };
    Ink k = ink_in(buf, ww, 0, (int)WW);
    // Single line at 12 pt spans roughly y=8..26 (height < 22 px); wrapping to 2-3 lines would push bottom >= 36.
    CHECK(k.count > 100 && k.bottom < 30,
          ">128B token wrapped prematurely: ink y=%d..%d (count=%d)", k.top, k.bottom, k.count);
    free(buf);
    ui_gpu_destroy(g);
    (void)pt;
}

int main(void) {
    Win w = open_win();
    float pt = 18.0f;
    check_measured_matches_drawn(w, "Hello world", pt);
    check_measured_matches_drawn(w, "שלום עולם", pt);
    check_mixed_ltr_rtl(w, pt);
    check_rtl_digits_and_latin(w, pt);
    check_arabic_and_digits(w, pt);
    check_rtl_multi_scalar_emoji(w, pt);
    check_rtl_neutral_mirroring_and_subrun_boundary(w, pt);
    ui_gpu_destroy(w.g);
    check_wrapped_rtl_line_order(pt);
    check_wrapped_rtl_linear_performance(pt);
    check_wrapped_rtl_over_128b_token_single_line(pt);
    return failed != 0;
}
