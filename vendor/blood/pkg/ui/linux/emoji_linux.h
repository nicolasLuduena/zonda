// Emojis for ui on Linux: which bytes of a text are one, and its picture from the system's colour
// font. text_linux.c draws with it and ui_text_measure (wgpu_linux.c) measures with it, so the two
// can't disagree. Nothing is loaded before the first emoji. Without a colour font none is found,
// and the text keeps its letters or boxes.
#pragma once
#include "../ui_ime.h"
#include <fontconfig/fontconfig.h>
#include <ft2build.h>
#include FT_FREETYPE_H
#include <hb.h>
#include <hb-ot.h>
#include <math.h>
#include <stdlib.h>
#include <string.h>

// The longest sequence that is looked at. A family with skin tones takes 41 bytes.
#define UI_EMOJI_BYTES  96u
#define UI_EMOJI_GLYPHS 8u
#define UI_EMOJI_CACHE  256u
#define UI_EMOJI_MAX_PX 256u

// One picture of a sequence, in parts of the letter size.
typedef struct { uint32_t gid; float adv, dx, dy; } UiEmojiGlyph;

typedef struct {
    uint8_t      bytes[UI_EMOJI_BYTES];
    uint32_t     len, count;
    UiEmojiGlyph glyphs[UI_EMOJI_GLYPHS];
} UiEmojiSeq;

typedef struct {
    bool         tried;
    FT_Face      ft;
    hb_font_t   *hb;
    hb_buffer_t *buf;
    float        em;
    UiEmojiSeq  *seqs;
} UiEmoji;

// A picture at its drawn size: four planes side by side (red, green, blue, alpha), each w by h,
// sRGB with the alpha multiplied in. The caller frees them.
typedef struct { uint8_t *planes; uint32_t w, h; int32_t left, top; } UiEmojiPic;

// Unicode 17's Emoji_Presentation: what is a picture without a variation selector asking for it.
// perl -CS -e 'for (0..0x1FFFF) { printf "%X\n", $_ if chr =~ /\p{Emoji_Presentation}/ }'
static const uint32_t ui_emoji_ranges[][2] = {
    { 0x231A, 0x231B }, { 0x23E9, 0x23EC }, { 0x23F0, 0x23F0 }, { 0x23F3, 0x23F3 }, { 0x25FD, 0x25FE }, { 0x2614, 0x2615 },
    { 0x2648, 0x2653 }, { 0x267F, 0x267F }, { 0x2693, 0x2693 }, { 0x26A1, 0x26A1 }, { 0x26AA, 0x26AB }, { 0x26BD, 0x26BE },
    { 0x26C4, 0x26C5 }, { 0x26CE, 0x26CE }, { 0x26D4, 0x26D4 }, { 0x26EA, 0x26EA }, { 0x26F2, 0x26F3 }, { 0x26F5, 0x26F5 },
    { 0x26FA, 0x26FA }, { 0x26FD, 0x26FD }, { 0x2705, 0x2705 }, { 0x270A, 0x270B }, { 0x2728, 0x2728 }, { 0x274C, 0x274C },
    { 0x274E, 0x274E }, { 0x2753, 0x2755 }, { 0x2757, 0x2757 }, { 0x2795, 0x2797 }, { 0x27B0, 0x27B0 }, { 0x27BF, 0x27BF },
    { 0x2B1B, 0x2B1C }, { 0x2B50, 0x2B50 }, { 0x2B55, 0x2B55 }, { 0x1F004, 0x1F004 }, { 0x1F0CF, 0x1F0CF }, { 0x1F18E, 0x1F18E },
    { 0x1F191, 0x1F19A }, { 0x1F1E6, 0x1F1FF }, { 0x1F201, 0x1F201 }, { 0x1F21A, 0x1F21A }, { 0x1F22F, 0x1F22F }, { 0x1F232, 0x1F236 },
    { 0x1F238, 0x1F23A }, { 0x1F250, 0x1F251 }, { 0x1F300, 0x1F320 }, { 0x1F32D, 0x1F335 }, { 0x1F337, 0x1F37C }, { 0x1F37E, 0x1F393 },
    { 0x1F3A0, 0x1F3CA }, { 0x1F3CF, 0x1F3D3 }, { 0x1F3E0, 0x1F3F0 }, { 0x1F3F4, 0x1F3F4 }, { 0x1F3F8, 0x1F43E }, { 0x1F440, 0x1F440 },
    { 0x1F442, 0x1F4FC }, { 0x1F4FF, 0x1F53D }, { 0x1F54B, 0x1F54E }, { 0x1F550, 0x1F567 }, { 0x1F57A, 0x1F57A }, { 0x1F595, 0x1F596 },
    { 0x1F5A4, 0x1F5A4 }, { 0x1F5FB, 0x1F64F }, { 0x1F680, 0x1F6C5 }, { 0x1F6CC, 0x1F6CC }, { 0x1F6D0, 0x1F6D2 }, { 0x1F6D5, 0x1F6D8 },
    { 0x1F6DC, 0x1F6DF }, { 0x1F6EB, 0x1F6EC }, { 0x1F6F4, 0x1F6FC }, { 0x1F7E0, 0x1F7EB }, { 0x1F7F0, 0x1F7F0 }, { 0x1F90C, 0x1F93A },
    { 0x1F93C, 0x1F945 }, { 0x1F947, 0x1F9FF }, { 0x1FA70, 0x1FA7C }, { 0x1FA80, 0x1FA8A }, { 0x1FA8E, 0x1FAC6 }, { 0x1FAC8, 0x1FAC8 },
    { 0x1FACD, 0x1FADC }, { 0x1FADF, 0x1FAEA }, { 0x1FAEF, 0x1FAF8 },
};

static inline bool ui_emoji_is_picture(uint32_t cp) {
    size_t lo = 0, hi = sizeof(ui_emoji_ranges) / sizeof(ui_emoji_ranges[0]);
    while (lo < hi) {
        size_t mid = (lo + hi) / 2;
        if (cp > ui_emoji_ranges[mid][1]) lo = mid + 1;
        else hi = mid;
    }
    return lo < sizeof(ui_emoji_ranges) / sizeof(ui_emoji_ranges[0]) && cp >= ui_emoji_ranges[lo][0];
}

// Characters that can be a picture, alone or with a variation selector. The font decides.
static inline bool ui_emoji_may_be(uint32_t cp) {
    return cp == 0xA9u || cp == 0xAEu || (cp >= 0x203Cu && cp < 0x2C00u) || cp == 0x3030u || cp == 0x303Du
        || cp == 0x3297u || cp == 0x3299u || (cp >= 0x1F000u && cp < 0x20000u);
}

// Whether a text can hold an emoji at all: every one has a byte from 0xE2 on, and most texts none.
static inline bool ui_emoji_any(const uint8_t *s, uint32_t len) {
    uint32_t i = 0;
    for (; i + 8u <= len; i += 8u) {
        uint64_t w;
        memcpy(&w, s + i, 8u);
        if ((w & 0x8080808080808080uLL) == 0uLL) continue;
        for (uint32_t k = 0; k < 8u; k++) if (s[i + k] >= 0xE2u) return true;
    }
    for (; i < len; i++) if (s[i] >= 0xE2u) return true;
    return false;
}

// Whether one may start at s[at], from its first byte: most letters are told apart by this alone.
static inline bool ui_emoji_starts(const uint8_t *s, uint32_t len, uint32_t at) {
    uint8_t b = s[at];
    if (b >= 0x80u) return b >= 0xE2u || b == 0xC2u;
    return b <= '9' && at + 3u < len && s[at + 1u] >= 0xE2u;
}

// The installed font that has the symbol 'cp' as a letter, by a number that stays the same, or -1.
// Drawing and measuring ask the same table (text_linux.c), so they take the same font.
#define UI_SYMBOL_FACES 32
typedef struct { const char *path; int index; } UiSymbolFile;
int          ui_symbol_face(uint32_t cp);
UiSymbolFile ui_symbol_file(int face);

// Where the character is that the .notdef glyph i stands for, looked for from s[at], or UINT32_MAX.
// HarfBuzz gives all of a grapheme one cluster, also a letter joined to an emoji (a, U+200D, U+1F600).
static inline uint32_t ui_missing_at(FT_Face own, const hb_glyph_info_t *info, unsigned int count, unsigned int i, const uint8_t *s, uint32_t len, uint32_t at) {
    uint32_t cluster = info[i].cluster, end = len;
    unsigned int k = i;
    while (k + 1u < count && info[k].cluster == cluster) k++;
    if (info[k].cluster > cluster) end = info[k].cluster;
    // Right to left, the next cluster is on the left.
    for (k = i; k > 0u && info[k].cluster == cluster; k--) {}
    if (info[k].cluster > cluster && info[k].cluster < end) end = info[k].cluster;
    // From one byte after the last one found, which may be inside of it.
    while (at < end && at > cluster && (s[at] & 0xC0u) == 0x80u) at++;
    while (at < end) {
        uint32_t cp = ui_utf8_scalar_at(s, len, at);
        bool hidden = cp == 0x200Bu || cp == 0x200Cu || cp == 0x200Du || cp == 0x200Eu || cp == 0x200Fu
            || cp == 0x2060u || (cp >= 0x202Au && cp <= 0x202Eu) || (cp >= 0x2066u && cp <= 0x2069u)
            || (cp >= 0xFE00u && cp <= 0xFE0Fu) || (cp >= 0xE0000u && cp <= 0xE0FFFu);
        if (!hidden && FT_Get_Char_Index(own, cp) == 0u) return at;
        do at++; while (at < end && (s[at] & 0xC0u) == 0x80u);
    }
    return UINT32_MAX;
}

// The font counts when it has a coloured picture of U+1F600 that FreeType can draw.
static inline bool ui_emoji_open(UiEmoji *e, FT_Library lib, const char *path, int index) {
    if (FT_New_Face(lib, path, index, &e->ft) != 0) { e->ft = NULL; return false; }
    if (!FT_HAS_FIXED_SIZES(e->ft)) FT_Set_Pixel_Sizes(e->ft, 0, 32);
    else FT_Select_Size(e->ft, 0);
    FT_UInt gid = FT_Get_Char_Index(e->ft, 0x1F600u);
    bool ok = gid != 0u && FT_Load_Glyph(e->ft, gid, FT_LOAD_COLOR | FT_LOAD_RENDER) == 0
        && e->ft->glyph->bitmap.pixel_mode == FT_PIXEL_MODE_BGRA && e->ft->glyph->bitmap.width > 0u;
    hb_blob_t *blob = ok ? hb_blob_create_from_file(path) : NULL;
    hb_face_t *face = blob ? hb_face_create(blob, (unsigned)index) : NULL;
    if (face && hb_face_get_glyph_count(face) > 0u) {
        e->em = (float)hb_face_get_upem(face);
        e->hb = hb_font_create(face);
        hb_ot_font_set_funcs(e->hb);
        e->buf = hb_buffer_create();
        e->seqs = calloc(UI_EMOJI_CACHE, sizeof(UiEmojiSeq));
    }
    hb_face_destroy(face);
    hb_blob_destroy(blob);
    return e->seqs != NULL;
}

static inline void ui_emoji_close(UiEmoji *e) {
    if (e->hb) hb_font_destroy(e->hb);
    if (e->buf) hb_buffer_destroy(e->buf);
    if (e->ft) FT_Done_Face(e->ft);
    free(e->seqs);
    *e = (UiEmoji){ .tried = true };
}

// Opens the font on the first call: the first of Fontconfig's emoji fonts that can be drawn.
static inline bool ui_emoji_ready(UiEmoji *e, FT_Library lib) {
    if (e->tried) return e->seqs != NULL;
    e->tried = true;
    FcPattern *pat = FcPatternCreate();
    if (!pat) return false;
    FcPatternAddString(pat, FC_FAMILY, (const FcChar8 *)"emoji");
    FcPatternAddBool(pat, FC_COLOR, FcTrue);
    FcConfigSubstitute(NULL, pat, FcMatchPattern);
    FcDefaultSubstitute(pat);
    FcResult res = FcResultNoMatch;
    FcFontSet *all = FcFontSort(NULL, pat, FcFalse, NULL, &res);
    for (int i = 0; all && i < all->nfont && !e->seqs; i++) {
        FcBool colour = FcFalse;
        FcChar8 *file = NULL;
        int index = 0;
        if (FcPatternGetBool(all->fonts[i], FC_COLOR, 0, &colour) != FcResultMatch || !colour) continue;
        if (FcPatternGetString(all->fonts[i], FC_FILE, 0, &file) != FcResultMatch || !file) continue;
        if (FcPatternGetInteger(all->fonts[i], FC_INDEX, 0, &index) != FcResultMatch) index = 0;
        // The upper bits name an instance of a variable font, which hb_face_create doesn't take.
        if (!ui_emoji_open(e, lib, (const char *)file, index & 0xFFFF)) ui_emoji_close(e);
    }
    if (all) FcFontSetDestroy(all);
    FcPatternDestroy(pat);
    return e->seqs != NULL;
}

// The bytes of the emoji that starts at s[at], or 0 when what is there are letters (UTS #51). With
// 'missing' no font has a letter for it, so a picture is better than a box.
static inline uint32_t ui_emoji_span(UiEmoji *e, FT_Library lib, const uint8_t *s, uint32_t len, uint32_t at, bool missing) {
    #define UI_EMOJI_NEXT(cp) (ui_utf8_scalar_at(s, len, p) == (cp))
    // Never more than UI_EMOJI_BYTES: what is over is left out, a whole character at a time.
    #define UI_EMOJI_ROOM(n) (p + (n) - at <= UI_EMOJI_BYTES)
    #define UI_EMOJI_SIZE(cp) ((cp) < 0x80u ? 1u : (cp) < 0x800u ? 2u : (cp) < 0x10000u ? 3u : 4u)
    uint32_t cp = ui_utf8_scalar_at(s, len, at);
    uint32_t p = at + UI_EMOJI_SIZE(cp);
    if (cp == '#' || cp == '*' || (cp >= '0' && cp <= '9')) {
        // A keycap. A digit with only a variation selector stays a digit.
        if (UI_EMOJI_NEXT(0xFE0Fu)) p += 3u;
        return UI_EMOJI_NEXT(0x20E3u) && ui_emoji_ready(e, lib) ? p + 3u - at : 0u;
    }
    if (!ui_emoji_may_be(cp)) return 0u;
    if (cp >= 0x1F1E6u && cp <= 0x1F1FFu) {
        uint32_t second = ui_utf8_scalar_at(s, len, p);
        if (second < 0x1F1E6u || second > 0x1F1FFu) return missing && ui_emoji_ready(e, lib) ? 4u : 0u;
        return ui_emoji_ready(e, lib) ? 8u : 0u;
    }
    bool asked = missing || ui_emoji_is_picture(cp);
    for (bool first = true;; first = false) {
        uint32_t mark = ui_utf8_scalar_at(s, len, p);
        if (mark == 0xFE0Eu && first && !missing) return 0u;
        if ((mark == 0xFE0Fu || mark == 0xFE0Eu) && UI_EMOJI_ROOM(3u)) {
            p += 3u;
            asked = asked || mark == 0xFE0Fu;
            mark = ui_utf8_scalar_at(s, len, p);
        }
        if (mark >= 0x1F3FBu && mark <= 0x1F3FFu && UI_EMOJI_ROOM(4u)) { p += 4u; asked = true; }
        // The letters of a region's flag.
        else while (mark >= 0xE0020u && mark <= 0xE007Fu && UI_EMOJI_ROOM(4u)) { p += 4u; mark = ui_utf8_scalar_at(s, len, p); }
        if (!UI_EMOJI_NEXT(0x200Du)) break;
        uint32_t one = ui_utf8_scalar_at(s, len, p + 3u);
        if (!ui_emoji_may_be(one) || !UI_EMOJI_ROOM(3u + UI_EMOJI_SIZE(one))) break;
        p += 3u + UI_EMOJI_SIZE(one);
        asked = true;
    }
    #undef UI_EMOJI_NEXT
    #undef UI_EMOJI_ROOM
    #undef UI_EMOJI_SIZE
    return asked && ui_emoji_ready(e, lib) && FT_Get_Char_Index(e->ft, cp) != 0u ? p - at : 0u;
}

// The pictures of the emoji that starts at s[at], and in 'span' its bytes; NULL when it is none.
// One, except for a sequence that the font has no picture of: then its parts.
static inline const UiEmojiSeq *ui_emoji_at(UiEmoji *e, FT_Library lib, const uint8_t *s, uint32_t len, uint32_t at, bool missing, uint32_t *span) {
    uint32_t n = ui_emoji_span(e, lib, s, len, at, missing);
    *span = n;
    if (n == 0u) return NULL;
    uint32_t hash = 2166136261u;
    for (uint32_t i = 0; i < n; i++) hash = (hash ^ s[at + i]) * 16777619u;
    UiEmojiSeq *q = &e->seqs[(hash ^ hash >> 16) % UI_EMOJI_CACHE];
    if (q->len == n && memcmp(q->bytes, s + at, n) == 0) return q->count ? q : NULL;
    q->len = n;
    q->count = 0u;
    memcpy(q->bytes, s + at, n);
    hb_buffer_clear_contents(e->buf);
    hb_buffer_add_utf8(e->buf, (const char *)s + at, (int)n, 0, (int)n);
    hb_buffer_guess_segment_properties(e->buf);
    hb_shape(e->hb, e->buf, NULL, 0);
    unsigned int count = 0;
    const hb_glyph_info_t *info = hb_buffer_get_glyph_infos(e->buf, &count);
    const hb_glyph_position_t *pos = hb_buffer_get_glyph_positions(e->buf, &count);
    for (unsigned int i = 0; i < count && q->count < UI_EMOJI_GLYPHS; i++) {
        // Without a width it is a joiner or a selector that was used up.
        if (info[i].codepoint == 0u || pos[i].x_advance <= 0) continue;
        q->glyphs[q->count++] = (UiEmojiGlyph){
            .gid = info[i].codepoint, .adv = (float)pos[i].x_advance / e->em,
            .dx = (float)pos[i].x_offset / e->em, .dy = (float)pos[i].y_offset / e->em,
        };
    }
    return q->count ? q : NULL;
}

// The picture 'gid' for letters of 'px' pixels. The font has it in one large size, usually, so each
// pixel becomes the mean of those it covers.
static inline UiEmojiPic ui_emoji_draw(UiEmoji *e, uint32_t gid, float px) {
    UiEmojiPic out = { 0 };
    // Before the font draws: one that is scalable would make a bitmap of any size.
    if (!e || !e->ft || !(px > 0.0f) || !(px <= (float)UI_EMOJI_MAX_PX)) return out;
    float k = 1.0f;
    if (FT_HAS_FIXED_SIZES(e->ft)) {
        int best = 0;
        for (int i = 1; i < e->ft->num_fixed_sizes; i++) {
            float now = (float)e->ft->available_sizes[best].y_ppem / 64.0f, other = (float)e->ft->available_sizes[i].y_ppem / 64.0f;
            if (now < px ? other > now : other >= px && other < now) best = i;
        }
        float ppem = (float)e->ft->available_sizes[best].y_ppem / 64.0f;
        if (!(ppem > 0.0f) || FT_Select_Size(e->ft, best) != 0) return out;
        k = px / ppem;
    } else if (FT_Set_Char_Size(e->ft, 0, (FT_F26Dot6)lroundf(px * 64.0f), 72, 72) != 0) {
        return out;
    }
    if (FT_Load_Glyph(e->ft, gid, FT_LOAD_COLOR | FT_LOAD_RENDER) != 0) return out;
    const FT_Bitmap *bm = &e->ft->glyph->bitmap;
    if (bm->pixel_mode != FT_PIXEL_MODE_BGRA || !bm->buffer || bm->width == 0u || bm->rows == 0u
        || (uint32_t)abs(bm->pitch) / 4u < bm->width) return out;
    float w = roundf((float)bm->width * k), h = roundf((float)bm->rows * k);
    if (w > (float)UI_EMOJI_MAX_PX || h > (float)UI_EMOJI_MAX_PX) return out;
    out.w = w < 1.0f ? 1u : (uint32_t)w;
    out.h = h < 1.0f ? 1u : (uint32_t)h;
    out.left = (int32_t)lroundf((float)e->ft->glyph->bitmap_left * k);
    out.top = (int32_t)lroundf((float)e->ft->glyph->bitmap_top * k);
    out.planes = malloc((size_t)out.w * 4u * out.h);
    if (!out.planes) return (UiEmojiPic){ 0 };
    const uint8_t *first = bm->pitch >= 0 ? bm->buffer : bm->buffer + (size_t)(bm->rows - 1u) * (size_t)-bm->pitch;
    float sx = (float)bm->width / (float)out.w, sy = (float)bm->rows / (float)out.h;
    for (uint32_t y = 0; y < out.h; y++) {
        float y0 = (float)y * sy, y1 = y0 + sy;
        for (uint32_t x = 0; x < out.w; x++) {
            float x0 = (float)x * sx, x1 = x0 + sx, sum[4] = { 0 }, all = 0.0f;
            for (uint32_t r = (uint32_t)y0; r < bm->rows && (float)r < y1; r++) {
                float wy = fminf(y1, (float)r + 1.0f) - fmaxf(y0, (float)r);
                const uint8_t *px4 = first + (ptrdiff_t)r * bm->pitch;
                for (uint32_t c = (uint32_t)x0; c < bm->width && (float)c < x1; c++) {
                    float share = wy * (fminf(x1, (float)c + 1.0f) - fmaxf(x0, (float)c));
                    for (uint32_t i = 0; i < 4u; i++) sum[i] += share * (float)px4[c * 4u + i];
                    all += share;
                }
            }
            // FreeType gives blue, green, red, alpha.
            static const uint32_t plane[4] = { 2u, 1u, 0u, 3u };
            for (uint32_t i = 0; i < 4u; i++) {
                out.planes[(size_t)y * out.w * 4u + plane[i] * out.w + x] = (uint8_t)fminf(255.0f, roundf(all > 0.0f ? sum[i] / all : 0.0f));
            }
        }
    }
    return out;
}
