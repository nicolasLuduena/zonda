// Emojis in the window's text, looked at in the pixels: run by host_tests.blood. Nothing here opens a
// window. With --no-emoji-font the caller has hidden the computer's fonts (FONTCONFIG_FILE).
#include "ui_linux.h"
#include "emoji_linux.h"
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define W 420u
#define H 60u
#define X 20.0f
#define CHECK(x, ...) do { if (!(x)) { failed++; fprintf(stderr, "FAILED line %d: %s: ", __LINE__, #x); fprintf(stderr, __VA_ARGS__); fputc('\n', stderr); } } while (0)

static int failed, frames = 2;
static uint8_t px[W * 2 * H * 2 * 4];
typedef struct { UiGpu *g; float scale; uint32_t w, h; } Win;
// The pixels that differ from the background: their box, how many, and how many have a colour.
typedef struct { int left, right, top, bottom, count, coloured; } Ink;

static Win open_at(float scale) {
    Win w = { .g = ui_gpu_create(NULL, W, H, scale), .scale = scale, .w = (uint32_t)lroundf(W * scale), .h = (uint32_t)lroundf(H * scale) };
    if (!w.g) { fprintf(stderr, "no GPU\n"); exit(2); }
    static const char sans[] = "apps/kit/fonts/InstrumentSans-Regular.ttf";
    if (!ui_gpu_register_face(w.g, 16, (const uint8_t *)sans, sizeof(sans) - 1, 0)) { fprintf(stderr, "no window font\n"); exit(2); }
    return w;
}

static float wide(Win w, const char *s, float pt) {
    return ui_text_measure(ui_gpu_text(w.g), w.scale, (const uint8_t *)s, strlen(s), pt, 16, NULL, 0);
}

// Draws 's' at X in a line of 1.4 times its size, dark on light or light on dark, 'shift' pixels off.
static void draw(Win w, const char *s, float pt, bool light, uint8_t alpha, float shift) {
    float bg = light ? 1.0f : 0.01f;
    QuadInst q = { .rect = { 0, 0, W, H }, .fill = { (_Float16)bg, (_Float16)bg, (_Float16)bg, 1 } };
    TextRun t = { .rect = { X, 5, W - X, pt * 1.4f }, .byte_len = (uint32_t)strlen(s), .size_milli = (uint16_t)(pt * 16), .face = 16, .align = light ? UI_RUN_ON_LIGHT : UI_RUN_ON_DARK };
    t.shift = (blood_f32x2){ shift / w.scale, 0 };
    memset(t.rgba, light ? 20 : 235, 3);
    t.rgba[3] = alpha;
    for (int i = 0; i < frames; i++) ui_gpu_render(w.g, &q, 1, &t, 1, (const uint8_t *)s, strlen(s), NULL, 0, NULL, 0, NULL, 0, 0);
    if (ui_gpu_read_pixels(w.g, px, sizeof(px)) != (uint64_t)w.w * w.h * 4) { fprintf(stderr, "no pixels\n"); exit(2); }
}

static Ink ink(Win w, int from, int to) {
    Ink k = { .left = 1 << 20, .right = -1, .top = 1 << 20, .bottom = -1 };
    const uint8_t *bg = px + (w.w * w.h - 1) * 4;
    for (int y = 0; y < (int)w.h; y++) for (int x = from < 0 ? 0 : from; x < to && x < (int)w.w; x++) {
        const uint8_t *p = px + (y * (int)w.w + x) * 4;
        if (abs(p[0] - bg[0]) < 12 && abs(p[1] - bg[1]) < 12 && abs(p[2] - bg[2]) < 12) continue;
        k.count++;
        int hi = p[0] > p[1] ? p[0] : p[1], lo = p[0] < p[1] ? p[0] : p[1];
        hi = p[2] > hi ? p[2] : hi; lo = p[2] < lo ? p[2] : lo;
        if (hi - lo > 60) k.coloured++;
        if (x < k.left) k.left = x;
        if (x > k.right) k.right = x;
        if (y < k.top) k.top = y;
        if (y > k.bottom) k.bottom = y;
    }
    return k;
}

static Ink all(Win w) { return ink(w, 0, (int)w.w); }

static const char *const emojis[] = {
    "😀", "🚀", "✅", "✨", "👍🏽", "👩🏿‍🚀", "🇦🇷", "🇯🇵", "👨‍👩‍👧‍👦", "🏳️‍🌈", "❤️‍🔥", "❤️", "⚠️", "©️", "1️⃣", "#️⃣", "🏴󠁧󠁢󠁥󠁮󠁧󠁿",
};

static void each_is_one_picture(Win w, float pt, bool light) {
    float one = wide(w, "😀", pt);
    for (size_t i = 0; i < sizeof(emojis) / sizeof(emojis[0]); i++) {
        const char *s = emojis[i];
        float size = wide(w, s, pt);
        CHECK(fabsf(size - one) < 0.01f && one > pt && one < pt * 1.5f, "%s at %g x%g is %g wide, not %g", s, pt, w.scale, size, one);
        draw(w, s, pt, light, 255, 0);
        Ink k = all(w);
        CHECK(k.count > pt * w.scale * pt * w.scale * 0.3f, "%s at %g x%g light %d: %d pixels", s, pt, w.scale, light, k.count);
        // Noto draws a family as a grey silhouette, and © in black.
        if (strcmp(s, "©️") != 0 && strcmp(s, "👨‍👩‍👧‍👦") != 0) CHECK(k.coloured > k.count / 20, "%s at %g x%g light %d: %d of %d in colour", s, pt, w.scale, light, k.coloured, k.count);
        CHECK(k.left >= (int)(X * w.scale) - 1 && k.right <= (int)ceilf((X + size) * w.scale) + 1, "%s at %g x%g: %d..%d", s, pt, w.scale, k.left, k.right);
        // It is whole: neither the top nor the bottom of the line cuts it.
        CHECK(k.top > (int)(5 * w.scale) - 1 && k.bottom < (int)ceilf((5 + pt * 1.4f) * w.scale), "%s at %g x%g: rows %d..%d", s, pt, w.scale, k.top, k.bottom);
    }
}

static void sentence_stays_in_line(Win w, float pt, bool light) {
    float h = wide(w, "H", pt), smile = wide(w, "H😀", pt), whole = wide(w, "H😀H", pt);
    CHECK(fabsf(smile - h - wide(w, "😀", pt)) < 0.01f && fabsf(whole - smile - h) < 0.01f, "%g + emoji + %g is %g", h, h, whole);
    draw(w, "H", pt, light, 255, 0);
    Ink alone = all(w);
    draw(w, "H😀H", pt, light, 255, 0);
    Ink first = ink(w, 0, (int)floorf((X + h) * w.scale)), last = ink(w, (int)floorf((X + smile) * w.scale) + 1, (int)w.w);
    CHECK(first.top == alone.top && first.bottom == alone.bottom, "rows %d..%d, alone %d..%d", first.top, first.bottom, alone.top, alone.bottom);
    CHECK(last.top == alone.top && last.bottom == alone.bottom, "rows %d..%d, alone %d..%d", last.top, last.bottom, alone.top, alone.bottom);
    float ends = (X + whole) * w.scale;
    CHECK(last.right < ends + 1 && last.right > ends - h * w.scale * 0.4f, "ends at %d, measured %g", last.right, ends);
}

// Whether some font on this computer has it as a letter, in one colour.
static bool a_font_has(const char *s) {
    FcPattern *pat = FcPatternCreate();
    FcCharSet *set = FcCharSetCreate();
    FcObjectSet *none = FcObjectSetCreate();
    FcCharSetAddChar(set, ui_utf8_scalar_at((const uint8_t *)s, (uint32_t)strlen(s), 0));
    FcPatternAddCharSet(pat, FC_CHARSET, set);
    FcPatternAddBool(pat, FC_COLOR, FcFalse);
    FcPatternAddBool(pat, FC_OUTLINE, FcTrue);
    FcFontSet *found = FcFontList(NULL, pat, none);
    bool any = found && found->nfont > 0;
    if (found) FcFontSetDestroy(found);
    FcObjectSetDestroy(none);
    FcCharSetDestroy(set);
    FcPatternDestroy(pat);
    return any;
}

static void symbols_stay_letters(Win w, bool light) {
    static const char *const letters[] = { "✓", "→", "©", "1", "#", "™", "⚠", "❤", "★", "1️",
        "⚙", "♀", "♂", "☺", "☹", "♻", "⚖", "⚛", "☯", "♾", "↩", "↪", "↔", "ℹ", "☎", "✈", "✏" };
    for (size_t i = 0; i < sizeof(letters) / sizeof(letters[0]); i++) {
        if (!a_font_has(letters[i])) continue;
        draw(w, letters[i], 16, light, 255, 0);
        Ink k = all(w);
        CHECK(k.count > 0 && k.coloured == 0, "%s light %d: %d pixels, %d in colour", letters[i], light, k.count, k.coloured);
    }
    // And not a box: no two are alike. These differ from what a missing letter shows.
    draw(w, "\u0378", 16, light, 255, 0);
    static uint8_t box[sizeof(px)];
    memcpy(box, px, sizeof(px));
    for (size_t i = 0; i < sizeof(letters) / sizeof(letters[0]); i++) {
        if (!a_font_has(letters[i])) continue;
        draw(w, letters[i], 16, light, 255, 0);
        CHECK(memcmp(box, px, w.w * w.h * 4) != 0, "%s is a box", letters[i]);
    }
}

static void moves_and_fades(Win w) {
    draw(w, "🚀", 24, false, 255, 0);
    Ink rest = all(w);
    draw(w, "🚀", 24, false, 255, 0.5f);
    Ink moved = all(w);
    CHECK(moved.coloured > rest.coloured * 8 / 10 && moved.left >= rest.left - 1 && moved.right <= rest.right + 1, "%d..%d in motion, %d..%d at rest", moved.left, moved.right, rest.left, rest.right);
    draw(w, "🚀", 24, false, 40, 0);
    CHECK(all(w).coloured > 0 && all(w).coloured < rest.coloured, "%d in colour when faded, %d when not", all(w).coloured, rest.coloured);
}

// A letter joined to an emoji is drawn once, and the emoji after it.
static void joined_to_a_letter(Win w) {
    static const char *const letters[] = { "a", "ه", "1" };
    for (int i = 0; i < 3; i++) {
        char prefix[8], s[16];
        snprintf(prefix, sizeof(prefix), "%s\u200D", letters[i]);
        snprintf(s, sizeof(s), "%s😀", prefix);
        float both = wide(w, prefix, 16) + wide(w, "😀", 16);
        CHECK(fabsf(wide(w, s, 16) - both) < 0.01f, "%s is %g wide, not %g", s, wide(w, s, 16), both);
        draw(w, "😀", 16, false, 255, 0);
        int coloured = all(w).coloured;
        draw(w, s, 16, false, 255, 0);
        CHECK(abs(all(w).coloured - coloured) <= coloured / 10, "%s: %d in colour, not %d", s, all(w).coloured, coloured);
    }
}

// A sequence longer than any real one is cut between two characters, and what is over is left out.
static void too_long_is_cut_whole(Win w) {
    char thumbs[128] = "👍", flag[256] = "🏴", s[300];
    for (int i = 1; i < 14; i++) strcat(thumbs, "\u200D👍");
    for (int i = 0; i < 40; i++) strcat(flag, "\U000E0067");
    snprintf(s, sizeof(s), "%s🏽", thumbs);
    CHECK(fabsf(wide(w, s, 11) - wide(w, thumbs, 11)) < 0.01f, "%g wide, not %g", wide(w, s, 11), wide(w, thumbs, 11));
    FT_Library lib;
    if (FT_Init_FreeType(&lib) != 0) { fprintf(stderr, "no FreeType\n"); exit(2); }
    UiEmoji e = { 0 };
    const char *const longs[] = { s, flag };
    for (int i = 0; i < 2; i++) {
        uint32_t len = (uint32_t)strlen(longs[i]), n = ui_emoji_span(&e, lib, (const uint8_t *)longs[i], len, 0, false);
        CHECK(n > 80 && n <= UI_EMOJI_BYTES && ((uint8_t)longs[i][n] & 0xC0) != 0x80, "cut after %u of %u bytes", n, len);
    }
    ui_emoji_close(&e);
    FT_Done_FreeType(lib);
}

// A size that can't be drawn is refused before the font does any work, also by a scalable font.
static void bad_sizes_draw_nothing(void) {
    FT_Library lib;
    UiEmoji e = { 0 }, scalable = { 0 }, empty = { 0 };
    if (FT_Init_FreeType(&lib) != 0 || !ui_emoji_ready(&e, lib) || FT_New_Face(lib, "apps/kit/fonts/InstrumentSans-Regular.ttf", 0, &scalable.ft) != 0) { fprintf(stderr, "no font\n"); exit(2); }
    FT_Set_Pixel_Sizes(scalable.ft, 0, 32);
    uint32_t gid = FT_Get_Char_Index(e.ft, 0x1F600);
    UiEmojiPic good = ui_emoji_draw(&e, gid, 20);
    CHECK(good.planes && good.w > 15 && good.h > 15, "%ux%u", good.w, good.h);
    free(good.planes);
    static const float bad[] = { NAN, INFINITY, -INFINITY, 0, -16, 257, 16383.75f };
    for (size_t i = 0; i < sizeof(bad) / sizeof(bad[0]); i++) {
        UiEmojiPic a = ui_emoji_draw(&e, gid, bad[i]), b = ui_emoji_draw(&scalable, FT_Get_Char_Index(scalable.ft, 'H'), bad[i]);
        CHECK(!a.planes && a.w == 0 && !b.planes && b.w == 0, "%g draws %ux%u and %ux%u", bad[i], a.w, a.h, b.w, b.h);
        CHECK(scalable.ft->size->metrics.y_ppem == 32 && scalable.ft->glyph->bitmap.rows == 0, "%g reached the font", bad[i]);
    }
    CHECK(!ui_emoji_draw(NULL, gid, 16).planes && !ui_emoji_draw(&empty, gid, 16).planes, "a picture without a font");
    ui_emoji_close(&scalable);
    ui_emoji_close(&e);
    FT_Done_FreeType(lib);
}

static uint32_t atlas_rows(Win w) {
    const uint8_t *atlas = ui_text_atlas(ui_gpu_text(w.g));
    uint32_t y = UI_ATLAS_DIM;
    for (; y > 0; y--) for (uint32_t x = 0; x < UI_ATLAS_DIM / 2; x++) if (atlas[(y - 1) * UI_ATLAS_DIM + x]) return y;
    return y;
}

// More pictures than the atlas has room for: it starts over. Only the frame that filled it may lack
// some, and the next is whole.
static void many_do_not_fill_it(Win w) {
    draw(w, "😀🚀", 24, false, 255, 0);
    Ink before = all(w);
    int restarts = 0, lacking = 0;
    uint32_t rows = atlas_rows(w);
    char s[8 * 4 + 1] = { 0 };
    frames = 1;
    for (float pt = 36; pt > 30 && restarts == 0; pt--) for (uint32_t cp = 0x1F400; cp < 0x1F4F8; cp += 8) {
        for (uint32_t i = 0; i < 8; i++) {
            uint32_t c = cp + i;
            memcpy(s + i * 4, (char[4]){ (char)0xF0, (char)(0x80 | (c >> 12 & 0x3F)), (char)(0x80 | (c >> 6 & 0x3F)), (char)(0x80 | (c & 0x3F)) }, 4);
        }
        draw(w, s, pt, false, 255, 0);
        Ink first = all(w);
        draw(w, s, pt, false, 255, 0);
        Ink next = all(w);
        lacking += memcmp(&first, &next, sizeof(first)) != 0;
        CHECK(next.coloured > 300 && next.right > (X + 7 * pt) * w.scale, "U+%X: %d in colour up to %d", cp, next.coloured, next.right);
        uint32_t now = atlas_rows(w);
        restarts += now < rows;
        rows = now;
    }
    CHECK(restarts > 0 && lacking <= restarts, "started over %d times, %d frames lacked some", restarts, lacking);
    draw(w, "😀🚀", 24, false, 255, 0);
    Ink after = all(w);
    frames = 2;
    CHECK(memcmp(&before, &after, sizeof(before)) == 0, "%d pixels before, %d after", before.count, after.count);
}

int main(int argc, char **argv) {
    if (argc > 1 && !strcmp(argv[1], "--no-emoji-font")) {
        Win w = open_at(1);
        for (size_t i = 0; i < sizeof(emojis) / sizeof(emojis[0]); i++) {
            CHECK(wide(w, emojis[i], 16) > 0, "%s has no width", emojis[i]);
            draw(w, emojis[i], 16, false, 255, 0);
            Ink k = all(w);
            CHECK(k.count > 0 && k.coloured == 0, "%s: %d pixels, %d in colour", emojis[i], k.count, k.coloured);
        }
        ui_gpu_destroy(w.g);
        return failed != 0;
    }
    bad_sizes_draw_nothing();
    static const float scales[] = { 1, 1.25f, 2 }, sizes[] = { 11, 12.5f, 13, 16, 22, 30 };
    for (int s = 0; s < 3; s++) {
        Win w = open_at(scales[s]);
        for (int light = 0; light < 2; light++) {
            for (int p = 0; p < 6; p++) {
                each_is_one_picture(w, sizes[p], light);
                sentence_stays_in_line(w, sizes[p], light);
            }
            symbols_stay_letters(w, light);
            if (argc > 1) {
                char path[600];
                snprintf(path, sizeof(path), "%s/emoji-%g-%s.png", argv[1], scales[s], light ? "light" : "dark");
                draw(w, "Hello 😀👍🏽 ship 🚀 🇦🇷 👨‍👩‍👧‍👦 1️⃣ ❤️ ⚠️ ⚠ ✓ → © ✅ 1", 13, light, 255, 0);
                ui_gpu_save_png(w.g, path);
            }
        }
        moves_and_fades(w);
        joined_to_a_letter(w);
        too_long_is_cut_whole(w);
        many_do_not_fill_it(w);
        ui_gpu_destroy(w.g);
    }
    return failed != 0;
}
