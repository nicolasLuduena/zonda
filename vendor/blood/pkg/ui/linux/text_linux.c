// HarfBuzz + FreeType + Fontconfig text for ui on Linux (pkg/ui/linux/text_linux.c): TextRuns
// shaped into 32-byte GlyphInst against one R8 2048x2048 atlas in 4 subpixel bins, the same
// instances, clip rects and layout rules metal_mac.m makes with CoreText (single lines centred on
// their rect with an ellipsis when they overflow it, and runs taller than 2.2 lines wrapped at
// 1.0 times the face's line height with no paragraph spacing).
#define _POSIX_C_SOURCE 200809L
#include "ui_linux.h"
#include "../ui_ime.h"
#include "../ui_clips.h"
#if UI_LINUX_HAS_TEXT
#include "emoji_linux.h"
#include "bidi_linux.h"
UI_LINUX_DEP_LIB("harfbuzz");
UI_LINUX_DEP_LIB("fontconfig");
UI_LINUX_DEP_LIB("freetype");
#include <math.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>
#include <fontconfig/fontconfig.h>
#include <ft2build.h>
#include FT_FREETYPE_H
#include FT_TRUETYPE_TABLES_H
#include <hb.h>
#include <hb-ft.h>

#define FONT_CACHE   96u
// The glyph map is open-addressed; GLYPH_BITS sizes it, a power of two.
#define GLYPH_BITS   14u
#define GLYPH_CAP    (1u << GLYPH_BITS)
#define SHAPE_INIT_CAP 4096u
#define SHAPE_CACHE_SETS       128u
#define SHAPE_CACHE_WAYS       4u
#define SHAPE_CACHE_CAP        (SHAPE_CACHE_SETS * SHAPE_CACHE_WAYS)
#define SHAPE_CACHE_MAX_BYTES  512u
#define SHAPE_CACHE_MAX_GLYPHS 256u
_Static_assert((SHAPE_CACHE_SETS & (SHAPE_CACHE_SETS - 1u)) == 0u, "SHAPE_CACHE_SETS must be power of two");
_Static_assert(SHAPE_CACHE_MAX_GLYPHS <= SHAPE_INIT_CAP, "SHAPE_CACHE_MAX_GLYPHS must fit SHAPE_INIT_CAP");
#define MAX_LINES    64u
#define PATH_CAP     1024u
// Largest glyph that fits an empty atlas with its 1 px border under `shelf + dim + 1 < UI_ATLAS_DIM`,
// so an oversized glyph is cached empty instead of triggering an atlas_full reset every frame.
#define GLYPH_MAX_PX        (UI_ATLAS_DIM - 3u)
// Above 128 px, keep one raster per glyph instead of four subpixel bins (matches metal_mac.m).
#define GLYPH_SINGLE_BIN_PX 128u
// The fallback face takes the slot after the last registrable one.
#define FALLBACK_SLOT UI_FACE_SLOTS
// Then the emoji font, whose glyphs come from emoji_linux.h, and the faces (ui_symbol_face) for
// symbols that the fallback lacks too, such as check marks, gears and warning signs.
#define EMOJI_SLOT    (UI_FACE_SLOTS + 1u)
#define SYMBOL_SLOT   (UI_FACE_SLOTS + 2u)

// Where a face slot's glyphs come from: a font file (or owned in-memory TTF/OTF buffer) and the face inside it.
typedef struct {
    char     path[PATH_CAP];
    int      index;
    uint8_t *mem;
    size_t   mem_len;
    bool     set;
} FaceFile;

// One face at one pixel size. key is (slot << 16) | (pixel size in quarter pixels).
typedef struct {
    uint32_t   key;
    FT_Face    ft;
    hb_font_t *hb;
    float      ascent_px;
    float      descent_px;
    float      line_px;
    float      cap_px;
    uint64_t   last_use;
    bool       used;
} SizedFont;

typedef struct {
    uint64_t key;
    uint16_t x, y, w, h;
    int16_t  bx, by;
    bool     used;
} GlyphEntry;

// Whose glyph it is: the run's own face, the fallback face, the emoji font, or from FROM_SYMBOLS on
// the symbol face of that number.
enum { FROM_OWN = 0, FROM_FALLBACK, FROM_EMOJI, FROM_SYMBOLS };

// One shaped glyph: its id in its face, its advance and offsets in pixels.
typedef struct {
    uint32_t gid;
    uint32_t cluster;
    float    adv, dx, dy;
    uint32_t from;
} Shaped;

// One cached shaped run: keyed by (font_key, fb_key, byte_len, bytes[0..byte_len]).
// `buf` holds a single allocation: `glyph_count` `Shaped` records followed by `byte_len` UTF-8 bytes.
typedef struct {
    uint64_t hash;
    uint64_t last_use;
    uint32_t font_key;
    uint32_t fb_key;
    uint32_t byte_len;
    uint32_t glyph_count;
    float    width_px;
    void    *buf;
    uint8_t  base_mode; // 0 auto (P2/P3), 1 forced LTR, 2 forced RTL
    bool     used;
} ShapeEntry;

static inline const Shaped *shape_entry_glyphs(const ShapeEntry *e) {
    return (const Shaped *)e->buf;
}

static inline const uint8_t *shape_entry_bytes(const ShapeEntry *e) {
    return (const uint8_t *)e->buf + (size_t)e->glyph_count * sizeof(Shaped);
}

struct UiText {
    FT_Library   ft;
    float        scale;
    FaceFile     faces[UI_FACE_SLOTS];
    FaceFile     fallback;
    UiEmoji      emoji;
    SizedFont    fonts[FONT_CACHE];
    uint64_t     clock;
    GlyphEntry   glyphs[GLYPH_CAP];
    uint8_t     *atlas;
    uint32_t     shelf_x, shelf_y, shelf_h;
    uint32_t     dirty_y0, dirty_y1;
    // Set when a glyph did not fit: ui_text_begin_frame starts the atlas over.
    bool         atlas_full;
    hb_buffer_t *buf;
    Shaped      *shaped;
    uint32_t     shaped_cap;
    ShapeEntry   shapes[SHAPE_CACHE_CAP];
};

static float srgb_to_lin(uint8_t c) {
    float s = (float)c / 255.0f;
    return s <= 0.04045f ? s / 12.92f : powf((s + 0.055f) / 1.055f, 2.4f);
}

// The Fontconfig weight of system weight w (0 regular, 1 medium, 2 semibold, 3 bold).
static int fc_weight(uint32_t w) {
    return w == 0 ? FC_WEIGHT_REGULAR : (w == 1 ? FC_WEIGHT_MEDIUM : (w == 2 ? FC_WEIGHT_SEMIBOLD : FC_WEIGHT_BOLD));
}

static bool name_matches(FcPattern *m, const char *object, const char *want) {
    FcChar8 *got = NULL;
    for (int i = 0; FcPatternGetString(m, object, i, &got) == FcResultMatch; i++) {
        if (got && strcasecmp((const char *)got, want) == 0) return true;
    }
    return false;
}

// The file Fontconfig answers for 'name' (a family, or a PostScript name when 'object' is
// FC_POSTSCRIPT_NAME) at 'weight'. With 'exact', only a face whose own name is 'name' counts:
// Fontconfig always answers something, so a substitute would otherwise pass for the family asked.
static bool fc_find(const char *object, const char *name, int weight, bool exact, FaceFile *out) {
    FcPattern *pat = FcPatternCreate();
    if (!pat) return false;
    FcPatternAddString(pat, object, (const FcChar8 *)name);
    FcPatternAddInteger(pat, FC_WEIGHT, weight);
    FcConfigSubstitute(NULL, pat, FcMatchPattern);
    FcDefaultSubstitute(pat);
    FcResult res = FcResultNoMatch;
    FcPattern *m = FcFontMatch(NULL, pat, &res);
    bool ok = false;
    if (m) {
        FcChar8 *file = NULL;
        int index = 0;
        if (FcPatternGetString(m, FC_FILE, 0, &file) == FcResultMatch && file &&
            (!exact || name_matches(m, object, name))) {
            if (FcPatternGetInteger(m, FC_INDEX, 0, &index) != FcResultMatch) index = 0;
            snprintf(out->path, sizeof(out->path), "%s", (const char *)file);
            out->index = index;
            out->set = true;
            ok = true;
        }
        FcPatternDestroy(m);
    }
    FcPatternDestroy(pat);
    return ok;
}

static void forget_glyphs(UiText *t) {
    memset(t->glyphs, 0, sizeof(t->glyphs));
    memset(t->atlas, 0, (size_t)UI_ATLAS_DIM * UI_ATLAS_DIM);
    t->shelf_x = 1; t->shelf_y = 1; t->shelf_h = 0;
    t->dirty_y0 = 0; t->dirty_y1 = UI_ATLAS_DIM;
    t->atlas_full = false;
}

static void forget_shapes(UiText *t) {
    for (uint32_t i = 0; i < SHAPE_CACHE_CAP; i++) {
        free(t->shapes[i].buf);
    }
    memset(t->shapes, 0, sizeof(t->shapes));
}

static void drop_font(SizedFont *f) {
    if (f->hb) hb_font_destroy(f->hb);
    if (f->ft) FT_Done_Face(f->ft);
    memset(f, 0, sizeof(*f));
}

UiText *ui_text_create(float scale) {
    UiText *t = calloc(1, sizeof(UiText));
    if (!t) return NULL;
    t->atlas = calloc((size_t)UI_ATLAS_DIM * UI_ATLAS_DIM, 1);
    t->buf = hb_buffer_create();
    if (!t->atlas || !hb_buffer_allocation_successful(t->buf) || FT_Init_FreeType(&t->ft) != 0 || !FcInit()) {
        ui_text_destroy(t);
        return NULL;
    }
    t->scale = (isfinite(scale) && scale >= 0.25f) ? scale : 1.0f;
    for (uint32_t w = 0; w < 4; w++) fc_find(FC_FAMILY, "sans-serif", fc_weight(w), false, &t->faces[w]);
    fc_find(FC_FAMILY, "monospace", FC_WEIGHT_REGULAR, false, &t->faces[UI_FACE_MONO]);
    fc_find(FC_FAMILY, "sans-serif", FC_WEIGHT_LIGHT, false, &t->faces[UI_FACE_LIGHT]);
    fc_find(FC_FAMILY, "monospace", FC_WEIGHT_REGULAR, false, &t->faces[UI_FACE_TABULAR_MONO]);
    if (!fc_find(FC_FAMILY, "DejaVu Sans", FC_WEIGHT_REGULAR, true, &t->fallback) &&
        !fc_find(FC_FAMILY, "Noto Sans", FC_WEIGHT_REGULAR, true, &t->fallback)) {
        t->fallback = t->faces[0];
    }
    if (!t->faces[0].set) {
        fprintf(stderr, "ui text: Fontconfig found no sans-serif face\n");
        ui_text_destroy(t);
        return NULL;
    }
    forget_glyphs(t);
    return t;
}

void ui_text_destroy(UiText *t) {
    if (!t) return;
    for (uint32_t i = 0; i < FONT_CACHE; i++) {
        if (t->fonts[i].used) drop_font(&t->fonts[i]);
    }
    for (uint32_t i = 0; i < UI_FACE_SLOTS; i++) {
        free(t->faces[i].mem);
        t->faces[i].mem = NULL;
        t->faces[i].mem_len = 0u;
    }
    if (t->buf) hb_buffer_destroy(t->buf);
    ui_emoji_close(&t->emoji);
    if (t->ft) FT_Done_FreeType(t->ft);
    free(t->shaped);
    free(t->atlas);
    forget_shapes(t);
    free(t);
}

void ui_text_set_scale(UiText *t, float scale) {
    if (!t || !isfinite(scale) || scale < 0.25f || scale == t->scale) return;
    // Faces are sized in pixels, and glyphs rasterized at the old scale would draw at the wrong size.
    t->scale = scale;
    for (uint32_t i = 0; i < FONT_CACHE; i++) {
        if (t->fonts[i].used) drop_font(&t->fonts[i]);
    }
    t->atlas_full = true;
    forget_shapes(t);
}

bool ui_text_begin_frame(UiText *t) {
    if (!t || !t->atlas_full) return false;
    forget_glyphs(t);
    return true;
}

bool ui_text_register_face(UiText *t, uint32_t face, const uint8_t *spec, uint64_t spec_len, uint32_t weight) {
    if (!t || face < UI_FACE_USER || face >= UI_FACE_SLOTS || !spec || spec_len == 0 || spec_len >= PATH_CAP) return false;
    if (memchr(spec, 0, (size_t)spec_len) != NULL) return false;
    char name[PATH_CAP];
    memcpy(name, spec, (size_t)spec_len);
    name[spec_len] = 0;
    FaceFile found = { .set = false };
    if (memchr(name, '/', (size_t)spec_len)) {
        // A spec with a slash is a font file; it counts only when FreeType opens a face in it.
        FT_Face probe = NULL;
        if (FT_New_Face(t->ft, name, 0, &probe) == 0) {
            FT_Done_Face(probe);
            snprintf(found.path, sizeof(found.path), "%s", name);
            found.set = true;
        }
    } else {
        int w = fc_weight(weight > 3 ? 3 : weight);
        if (!fc_find(FC_FAMILY, name, w, true, &found)) fc_find(FC_POSTSCRIPT_NAME, name, w, true, &found);
    }
    // Whatever the slot held before, no glyph or sized face made from it is used again.
    for (uint32_t i = 0; i < FONT_CACHE; i++) {
        if (t->fonts[i].used && (t->fonts[i].key >> 16) == face) drop_font(&t->fonts[i]);
    }
    free(t->faces[face].mem);
    t->atlas_full = true;
    forget_shapes(t);
    t->faces[face] = found;
    return found.set;
}

bool ui_text_register_face_bytes(UiText *t, uint32_t face, const uint8_t *bytes, uint64_t len, uint32_t weight) {
    (void)weight;
    if (!t || face < UI_FACE_USER || face >= UI_FACE_SLOTS || !bytes || len == 0uLL || len > (64uLL << 20)) return false;
    uint8_t *copy = (uint8_t *)malloc((size_t)len);
    if (!copy) return false;
    memcpy(copy, bytes, (size_t)len);
    FT_Face probe = NULL;
    if (FT_New_Memory_Face(t->ft, copy, (FT_Long)len, 0, &probe) != 0) {
        free(copy);
        return false;
    }
    FT_Done_Face(probe);
    for (uint32_t i = 0; i < FONT_CACHE; i++) {
        if (t->fonts[i].used && (t->fonts[i].key >> 16) == face) drop_font(&t->fonts[i]);
    }
    free(t->faces[face].mem);
    t->atlas_full = true;
    forget_shapes(t);
    FaceFile found = { .mem = copy, .mem_len = (size_t)len, .set = true };
    t->faces[face] = found;
    return true;
}

// Slot 'slot' at 'px_q4' quarter pixels, made on first use and kept in a small LRU; a slot nobody
// filled is the regular sans.
static SizedFont *get_font_px(UiText *t, uint32_t slot, uint32_t px_q4) {
    const FaceFile *ff = &t->fallback;
    if (slot < FALLBACK_SLOT) {
        if (slot >= UI_FACE_SLOTS || !t->faces[slot].set) slot = 0;
        ff = &t->faces[slot];
    }
    uint32_t key = (slot << 16) | px_q4;
    uint32_t free_ix = FONT_CACHE, cold = FONT_CACHE;
    for (uint32_t i = 0; i < FONT_CACHE; i++) {
        SizedFont *f = &t->fonts[i];
        if (f->used && f->key == key) {
            f->last_use = ++t->clock;
            return f;
        }
        if (!f->used) {
            if (free_ix == FONT_CACHE) free_ix = i;
        } else if (cold == FONT_CACHE || f->last_use < t->fonts[cold].last_use) {
            cold = i;
        }
    }
    // Evicting a sized face leaves the atlas alone: a raster stays keyed by slot, size and glyph,
    // and the face made again for that key is the same face.
    SizedFont *f = &t->fonts[free_ix < FONT_CACHE ? free_ix : cold];
    if (f->used) drop_font(f);
    FT_Face face = NULL;
    if (slot < FALLBACK_SLOT && ff->mem != NULL) {
        if (FT_New_Memory_Face(t->ft, ff->mem, (FT_Long)ff->mem_len, ff->index, &face) != 0) return NULL;
    } else {
        UiSymbolFile file = slot >= SYMBOL_SLOT ? ui_symbol_file((int)(slot - SYMBOL_SLOT)) : (UiSymbolFile){ ff->path, ff->index };
        if (FT_New_Face(t->ft, file.path, file.index, &face) != 0) return NULL;
    }
    if (FT_Set_Char_Size(face, 0, (FT_F26Dot6)(px_q4 * 16u), 72, 72) != 0) {
        FT_Done_Face(face);
        return NULL;
    }
    hb_font_t *hb = hb_ft_font_create_referenced(face);
    if (!hb) {
        FT_Done_Face(face);
        return NULL;
    }
    f->key = key;
    f->ft = face;
    f->hb = hb;
    f->ascent_px = (float)face->size->metrics.ascender / 64.0f;
    f->descent_px = -(float)face->size->metrics.descender / 64.0f;
    f->line_px = fmaxf((float)face->size->metrics.height / 64.0f, f->ascent_px + f->descent_px);
    float cap_px = 0.0f;
    const TT_OS2 *os2 = (const TT_OS2 *)FT_Get_Sfnt_Table(face, FT_SFNT_OS2);
    if (os2 && os2->version >= 2u && os2->version != 0xFFFFu && os2->sCapHeight > 0 && face->units_per_EM > 0u) {
        cap_px = (float)FT_MulFix(os2->sCapHeight, face->size->metrics.y_scale) / 64.0f;
    }
    if (!(cap_px > 0.0f)) {
        FT_UInt h_gid = FT_Get_Char_Index(face, 'H');
        if (h_gid != 0u && FT_Load_Glyph(face, h_gid, FT_LOAD_DEFAULT | FT_LOAD_TARGET_LIGHT) == 0) {
            if (face->glyph->metrics.horiBearingY > 0) {
                cap_px = (float)face->glyph->metrics.horiBearingY / 64.0f;
            } else if (face->glyph->metrics.height > 0) {
                cap_px = (float)face->glyph->metrics.height / 64.0f;
            }
        }
    }
    f->cap_px = cap_px > 0.0f ? cap_px : 0.0f;
    f->last_use = ++t->clock;
    f->used = true;
    return f;
}

static SizedFont *get_font(UiText *t, uint32_t slot, uint16_t size_milli) {
    // A zero size is the invalid/non-positive sentinel: draw nothing, never clamp up to 6 pt.
    if (!t || size_milli == 0u) return NULL;
    float pt = (float)size_milli / 16.0f;
    if (pt < 6.0f) pt = 6.0f;
    float q4 = roundf(pt * t->scale * 4.0f);
    return get_font_px(t, slot, q4 < 24.0f ? 24u : (q4 > 65535.0f ? 65535u : (uint32_t)q4));
}

static const GlyphEntry *raster_new(UiText *t, SizedFont *f, bool emoji, uint32_t gid, uint32_t subbin, uint64_t key, uint32_t ix);

// With 'emoji' the glyph is a picture of the emoji font for letters of f's size.
static inline __attribute__((always_inline)) const GlyphEntry *raster(UiText *t, SizedFont *f, bool emoji, uint32_t gid, uint32_t subbin) {
    // slot and size 25 bits | glyph 24 | subpixel bin 2.
    uint32_t font = emoji ? (EMOJI_SLOT << 16) | (f->key & 0xFFFFu) : f->key;
    uint64_t key = ((uint64_t)font << 26) | ((uint64_t)(gid & 0xFFFFFFu) << 2) | (uint64_t)(subbin & 3u);
    uint32_t home = (uint32_t)((key * 0x9E3779B97F4A7C15uLL) >> (64u - GLYPH_BITS));
    uint32_t ix = GLYPH_CAP;
    for (uint32_t probe = 0; probe < 64u; probe++) {
        uint32_t i = (home + probe) & (GLYPH_CAP - 1u);
        if (!t->glyphs[i].used) { ix = i; break; }
        if (t->glyphs[i].key == key) return &t->glyphs[i];
    }
    // 64 occupied probes is a saturated map, not a missing glyph: start over.
    if (ix == GLYPH_CAP) { t->atlas_full = true; return NULL; }
    return raster_new(t, f, emoji, gid, subbin, key, ix);
}

// Puts a glyph in the atlas and in slot ix of the map. Apart from raster, which runs for each letter
// of each frame. A picture takes four times its width: its red, green, blue and alpha next to each
// other (glyph_fs).
static __attribute__((noinline)) const GlyphEntry *raster_new(UiText *t, SizedFont *f, bool emoji, uint32_t gid, uint32_t subbin, uint64_t key, uint32_t ix) {
    GlyphEntry *e = &t->glyphs[ix];

    UiEmojiPic pic = { 0 };
    FT_Bitmap planes = { 0 };
    const FT_Bitmap *bm = &planes;
    FT_Error err = 0;
    if (emoji) {
        pic = ui_emoji_draw(&t->emoji, gid, (float)(f->key & 0xFFFFu) * 0.25f);
        planes = (FT_Bitmap){ .buffer = pic.planes, .width = pic.w * 4u, .rows = pic.h, .pitch = (int)(pic.w * 4u), .pixel_mode = FT_PIXEL_MODE_GRAY };
    } else {
        FT_Vector delta = { (FT_Pos)(subbin * 16u), 0 };
        FT_Set_Transform(f->ft, NULL, &delta);
        err = FT_Load_Glyph(f->ft, gid, FT_LOAD_DEFAULT | FT_LOAD_TARGET_LIGHT);
        if (!err) err = FT_Render_Glyph(f->ft->glyph, FT_RENDER_MODE_NORMAL);
        FT_Set_Transform(f->ft, NULL, NULL);
        bm = &f->ft->glyph->bitmap;
        pic.left = f->ft->glyph->bitmap_left;
        pic.top = f->ft->glyph->bitmap_top;
    }
    uint32_t gw = err ? 0u : bm->width;
    uint32_t gh = err ? 0u : bm->rows;
    size_t stride = bm->pitch >= 0 ? (size_t)bm->pitch : (size_t)(-(ptrdiff_t)bm->pitch);
    FT_Int bl = err ? 0 : pic.left;
    FT_Int bt = err ? 0 : pic.top;
    if (gw == 0 || gh == 0 || gw > GLYPH_MAX_PX || gh > GLYPH_MAX_PX ||
        bl < INT16_MIN || bl > INT16_MAX || bt < INT16_MIN || bt > INT16_MAX ||
        !bm->buffer || stride < gw || bm->pixel_mode != FT_PIXEL_MODE_GRAY) {
        // Nothing to draw (a space, a colour bitmap, or larger than the atlas): remember that, so it is not loaded again.
        *e = (GlyphEntry){ .key = key, .used = true };
        free(pic.planes);
        return e;
    }
    uint32_t ax = t->shelf_x, ay = t->shelf_y, sh = t->shelf_h;
    if (ax + gw + 1u >= UI_ATLAS_DIM) {
        ax = 1u;
        ay += sh + 1u;
        sh = 0u;
    }
    if (ay + gh + 1u >= UI_ATLAS_DIM) {
        // Never wipe here: glyphs this frame already placed name these texels.
        t->atlas_full = true;
        free(pic.planes);
        return NULL;
    }
    for (uint32_t r = 0; r < gh; r++) {
        // A negative pitch is FreeType's bottom-up flow: the buffer holds the last row first, so
        // top row r sits (gh - 1 - r) rows of |pitch| bytes past the buffer, never before it.
        size_t row = (size_t)(bm->pitch >= 0 ? r : gh - 1u - r) * stride;
        memcpy(t->atlas + (size_t)(ay + r) * UI_ATLAS_DIM + ax, bm->buffer + row, gw);
    }
    free(pic.planes);
    t->shelf_x = ax + gw + 1u;
    t->shelf_y = ay;
    t->shelf_h = gh > sh ? gh : sh;
    if (ay < t->dirty_y0) t->dirty_y0 = ay;
    if (ay + gh > t->dirty_y1) t->dirty_y1 = ay + gh;
    *e = (GlyphEntry){
        .key = key,
        .x = (uint16_t)ax, .y = (uint16_t)ay, .w = (uint16_t)(emoji ? pic.w : gw), .h = (uint16_t)gh,
        .bx = (int16_t)bl, .by = (int16_t)bt,
        .used = true,
    };
    return e;
}

// The installed fonts, those that suit symbols best first, and the ones of them in use.
static struct {
    pthread_mutex_t lock;
    bool            sought;
    FcFontSet      *all;
    int             faces[UI_SYMBOL_FACES];
    int             count;
    struct { uint32_t cp; int face; } known[512];
} symbols = { .lock = PTHREAD_MUTEX_INITIALIZER };

static void symbols_list(void) {
    static const char *const first[] = { "Noto Sans Symbols", "Noto Sans Symbols 2", "sans-serif" };
    FcPattern *pat = FcPatternCreate();
    if (!pat) return;
    for (int i = 0; i < 3; i++) FcPatternAddString(pat, FC_FAMILY, (const FcChar8 *)first[i]);
    FcConfigSubstitute(NULL, pat, FcMatchPattern);
    FcDefaultSubstitute(pat);
    FcResult res = FcResultNoMatch;
    symbols.all = FcFontSort(NULL, pat, FcFalse, NULL, &res);
    FcPatternDestroy(pat);
}

// The first font with 'cp' in it, whatever was asked before, so that the answer never changes. One
// with letters of equal width comes last: it squeezes the symbols.
static int symbols_find(uint32_t cp) {
    int found = -1;
    for (int i = 0; symbols.all && i < symbols.all->nfont; i++) {
        FcPattern *p = symbols.all->fonts[i];
        FcCharSet *has = NULL;
        FcBool colour = FcFalse, outline = FcFalse;
        FcChar8 *file = NULL;
        int spacing = FC_PROPORTIONAL;
        if (FcPatternGetCharSet(p, FC_CHARSET, 0, &has) != FcResultMatch || !FcCharSetHasChar(has, cp)) continue;
        if (FcPatternGetBool(p, FC_COLOR, 0, &colour) == FcResultMatch && colour) continue;
        if (FcPatternGetBool(p, FC_OUTLINE, 0, &outline) != FcResultMatch || !outline) continue;
        if (FcPatternGetString(p, FC_FILE, 0, &file) != FcResultMatch || strlen((const char *)file) >= PATH_CAP) continue;
        if (FcPatternGetInteger(p, FC_SPACING, 0, &spacing) != FcResultMatch) spacing = FC_PROPORTIONAL;
        if (found < 0 || spacing < FC_MONO) found = i;
        if (spacing < FC_MONO) break;
    }
    if (found < 0) return -1;
    for (int k = 0; k < symbols.count; k++) if (symbols.faces[k] == found) return k;
    if (symbols.count == UI_SYMBOL_FACES) return -1;
    symbols.faces[symbols.count] = found;
    return symbols.count++;
}

int ui_symbol_face(uint32_t cp) {
    pthread_mutex_lock(&symbols.lock);
    if (!symbols.sought) { symbols.sought = true; symbols_list(); }
    uint32_t slot = cp % (sizeof(symbols.known) / sizeof(symbols.known[0]));
    if (symbols.known[slot].cp != cp) {
        symbols.known[slot].face = symbols_find(cp);
        symbols.known[slot].cp = cp;
    }
    int face = symbols.known[slot].face;
    pthread_mutex_unlock(&symbols.lock);
    return face;
}

UiSymbolFile ui_symbol_file(int face) {
    pthread_mutex_lock(&symbols.lock);
    FcPattern *p = symbols.all->fonts[symbols.faces[face]];
    pthread_mutex_unlock(&symbols.lock);
    // The list is kept as long as the program runs, and the path with it.
    FcChar8 *path = NULL;
    UiSymbolFile f = { 0 };
    FcPatternGetString(p, FC_FILE, 0, &path);
    if (FcPatternGetInteger(p, FC_INDEX, 0, &f.index) != FcResultMatch) f.index = 0;
    f.path = (const char *)path;
    return f;
}

static uint64_t hash_shape_key(uint32_t font_key, uint32_t fb_key, uint8_t base_mode, const uint8_t *s, uint32_t len) {
    uint64_t h = 0xcbf29ce484222325uLL;
    uint64_t hdr = ((uint64_t)font_key << 32) | (uint64_t)fb_key;
    for (uint32_t b = 0; b < 8u; b++) {
        h = (h ^ ((hdr >> (b * 8u)) & 0xFFuLL)) * 0x00000100000001b3uLL;
    }
    h = (h ^ (uint64_t)base_mode) * 0x00000100000001b3uLL;
    for (uint32_t b = 0; b < 4u; b++) {
        h = (h ^ (((uint64_t)len >> (b * 8u)) & 0xFFuLL)) * 0x00000100000001b3uLL;
    }
    for (uint32_t i = 0; i < len; i++) {
        h = (h ^ (uint64_t)s[i]) * 0x00000100000001b3uLL;
    }
    h = (h ^ (h >> 30)) * 0xbf58476d1ce4e5b9uLL;
    h = (h ^ (h >> 27)) * 0x94d049bb133111ebuLL;
    return h ^ (h >> 31);
}

// Grows the reusable shaped-glyph scratch buffer to hold at least 'need' glyphs.
// On allocation failure or overflow, keeps the existing buffer and returns its capacity.
static uint32_t ensure_shaped(UiText *t, uint32_t need) {
    if (need <= t->shaped_cap) return need;
    if ((size_t)need > SIZE_MAX / sizeof(Shaped)) return t->shaped_cap;
    uint32_t next = t->shaped_cap ? t->shaped_cap : SHAPE_INIT_CAP;
    while (next < need) {
        if (next > UINT32_MAX / 2u) { next = need; break; }
        next *= 2u;
    }
    if ((size_t)next > SIZE_MAX / sizeof(Shaped)) next = need;
    Shaped *grown = realloc(t->shaped, (size_t)next * sizeof(Shaped));
    if (!grown) return t->shaped_cap;
    t->shaped = grown;
    t->shaped_cap = next;
    return need;
}

// Picks the font for a non-space scalar inside a bidi run: primary f, fallback fb, or an
// installed system font via ui_symbol_face so Hebrew and Arabic shape in a face that covers them.
static SizedFont *pick_run_font(UiText *t, SizedFont *f, SizedFont *fb, uint32_t px_q4, uint32_t cp, uint32_t *out_from) {
    if (FT_Get_Char_Index(f->ft, cp) != 0u) { *out_from = FROM_OWN; return f; }
    if (fb && FT_Get_Char_Index(fb->ft, cp) != 0u) { *out_from = FROM_FALLBACK; return fb; }
    int sface = ui_symbol_face(cp);
    if (sface >= 0) {
        SizedFont *sf = get_font_px(t, SYMBOL_SLOT + (uint32_t)sface, px_q4);
        if (sf && FT_Get_Char_Index(sf->ft, cp) != 0u) {
            *out_from = FROM_SYMBOLS + (uint32_t)sface;
            return sf;
        }
    }
    *out_from = FROM_OWN;
    return f;
}

static void shape_segment(
    UiText *t, SizedFont *f, SizedFont *fb, SizedFont *run_f, uint32_t run_from,
    const uint8_t *s, uint32_t total_len, uint32_t seg_start, uint32_t seg_len,
    bool force_dir, bool is_rtl, bool any_emoji,
    uint32_t *io_n, uint32_t *io_cap, float *io_w, bool *io_cut
) {
    if (seg_len == 0u || !run_f) return;
    uint32_t seg_end = seg_start + seg_len;
    hb_buffer_clear_contents(t->buf);
    int hb_total = total_len > 0x7FFFFFFFu ? 0x7FFFFFFF : (int)total_len;
    int hb_seg = seg_len > 0x7FFFFFFFu ? 0x7FFFFFFF : (int)seg_len;
    hb_buffer_add_utf8(t->buf, (const char *)s, hb_total, seg_start, hb_seg);
    hb_buffer_guess_segment_properties(t->buf);
    if (force_dir) hb_buffer_set_direction(t->buf, is_rtl ? HB_DIRECTION_RTL : HB_DIRECTION_LTR);
    hb_shape(run_f->hb, t->buf, NULL, 0);
    unsigned int count = 0;
    const hb_glyph_info_t *info = hb_buffer_get_glyph_infos(t->buf, &count);
    const hb_glyph_position_t *pos = hb_buffer_get_glyph_positions(t->buf, &count);
    float px = (float)(f->key & 0xFFFFu) * 0.25f;
    uint32_t n = *io_n;
    uint32_t cap = ensure_shaped(t, n + (uint32_t)count);
    bool cut = *io_cut;
    uint32_t from = 0, to = 0, lost_in = UINT32_MAX, resume = 0;
    float w = *io_w;
    for (uint32_t i = 0; i < count; i++) {
        uint32_t at = info[i].cluster;
        // The rest of an emoji's own characters.
        if (at >= from && at < to) continue;
        if (n >= cap) { cut = true; break; }
        Shaped g = {
            .gid = info[i].codepoint, .cluster = info[i].cluster,
            .adv = (float)pos[i].x_advance / 64.0f,
            .dx = (float)pos[i].x_offset / 64.0f, .dy = (float)pos[i].y_offset / 64.0f,
            .from = run_from,
        };
        if (!any_emoji && g.gid != 0u) {
            t->shaped[n++] = g;
            w += g.adv;
            continue;
        }
        uint32_t span = 0;
        const UiEmojiSeq *seq = any_emoji && ui_emoji_starts(s, seg_end, at) ? ui_emoji_at(&t->emoji, t->ft, s, seg_end, at, false, &span) : NULL;
        uint32_t lost = at;
        if (g.gid == 0 && !seq) {
            bool again = lost_in == at;
            lost = ui_missing_at(run_f->ft, info, count, i, s, seg_end, again ? resume : at);
            // The rest of an emoji that a letter is joined to.
            if (lost == UINT32_MAX && again) continue;
            if (lost == UINT32_MAX) {
                if (ui_bidi_is_format_neutral(ui_utf8_scalar_at(s, seg_end, at))) continue;
                lost = at;
            }
            lost_in = at;
            if (lost != at && any_emoji) seq = ui_emoji_at(&t->emoji, t->ft, s, seg_end, lost, false, &span);
            resume = lost + (seq ? span : 1u);
        }
        if (g.gid == 0 && !seq) {
            uint32_t cp = ui_utf8_scalar_at(s, seg_end, lost);
            SizedFont *other = (run_f != f) ? f : fb;
            uint32_t whose = (run_f != f) ? FROM_OWN : FROM_FALLBACK;
            FT_UInt fg = other ? FT_Get_Char_Index(other->ft, cp) : 0u;
            if (!fg && run_f != f && fb && fb != run_f) {
                other = fb;
                whose = FROM_FALLBACK;
                fg = FT_Get_Char_Index(other->ft, cp);
            }
            if (!fg && (cp >= 0x80u || ui_emoji_may_be(cp))) {
                int face = ui_symbol_face(cp);
                other = face >= 0 ? get_font_px(t, SYMBOL_SLOT + (uint32_t)face, f->key & 0xFFFFu) : NULL;
                whose = FROM_SYMBOLS + (uint32_t)face;
                fg = other ? FT_Get_Char_Index(other->ft, cp) : 0u;
                // No font has a letter for it.
                if (!fg && ui_emoji_may_be(cp)) seq = ui_emoji_at(&t->emoji, t->ft, s, seg_end, lost, true, &span);
                if (seq) resume = lost + span;
            }
            if (fg && FT_Load_Glyph(other->ft, fg, FT_LOAD_DEFAULT | FT_LOAD_TARGET_LIGHT) == 0) {
                g = (Shaped){ .gid = fg, .cluster = at, .adv = (float)other->ft->glyph->advance.x / 64.0f, .from = whose };
            }
        }
        if (seq) {
            if (lost == at) {
                from = at;
                to = at + span;
            }
            uint32_t left = (uint32_t)count - i - 1u;
            if (n + seq->count + left > cap) cap = ensure_shaped(t, n + seq->count + left);
            for (uint32_t k = 0; k < seq->count; k++) {
                if (n >= cap) { cut = true; break; }
                const UiEmojiGlyph *pic = &seq->glyphs[k];
                t->shaped[n++] = (Shaped){ .gid = pic->gid, .cluster = at, .adv = pic->adv * px, .dx = pic->dx * px, .dy = pic->dy * px, .from = FROM_EMOJI };
                w += pic->adv * px;
            }
            continue;
        }
        t->shaped[n++] = g;
        w += g.adv;
    }
    *io_n = n;
    *io_cap = cap;
    *io_w = w;
    *io_cut = cut;
}

typedef struct {
    UiText    *t;
    SizedFont *f;
    SizedFont *fb;
    uint32_t   px_q4;
} TextPickCtx;

static void *text_pick_font_cb(void *ctx, uint32_t cp, uint32_t *out_from, FT_Face *out_ft) {
    TextPickCtx *pc = (TextPickCtx *)ctx;
    SizedFont *sf = pick_run_font(pc->t, pc->f, pc->fb, pc->px_q4, cp, out_from);
    *out_ft = sf ? sf->ft : NULL;
    return sf;
}

// Splits a single directional run by shaping font and isolates multi-scalar emoji sequences into
// LTR sub-runs, emitting sub-runs in visual order.
static void shape_bidi_run(
    UiText *t, SizedFont *f, SizedFont *fb, const uint8_t *s, uint32_t total_len,
    const UiBidiRun *r, bool any_emoji,
    uint32_t *io_n, uint32_t *io_cap, float *io_w, bool *io_cut
) {
    bool is_rtl = (r->level & 1u) != 0u;
    TextPickCtx pick_ctx = { .t = t, .f = f, .fb = fb, .px_q4 = f->key & 0xFFFFu };
    UiBidiSubRun stack_subs[UI_BIDI_STACK_SUBRUNS];
    UiBidiSubRun *subs = stack_subs;
    uint32_t nsub = ui_bidi_split_subruns(
        &t->emoji, t->ft, s, r, any_emoji, f, FROM_OWN,
        text_pick_font_cb, &pick_ctx, stack_subs, UI_BIDI_STACK_SUBRUNS, &subs
    );
    if (is_rtl) {
        for (uint32_t idx = nsub; idx > 0u; ) {
            idx--;
            shape_segment(t, f, fb, (SizedFont *)subs[idx].font, subs[idx].from, s, total_len,
                          subs[idx].start, subs[idx].len, true, subs[idx].is_rtl, any_emoji,
                          io_n, io_cap, io_w, io_cut);
        }
    } else {
        for (uint32_t idx = 0u; idx < nsub; idx++) {
            shape_segment(t, f, fb, (SizedFont *)subs[idx].font, subs[idx].from, s, total_len,
                          subs[idx].start, subs[idx].len, true, subs[idx].is_rtl, any_emoji,
                          io_n, io_cap, io_w, io_cut);
        }
    }
    if (subs != stack_subs) free(subs);
}

// Shapes 'len' bytes; a glyph 'f' lacks comes from the fallback or a symbol face, and an emoji from
// the emoji font. Answers the glyph count and, through width_px, their whole advance, and returns the
// glyphs in *out_glyphs. ui_text_measure (wgpu_linux.c) goes the same way.
static uint32_t shape_with_base(
    UiText *t, SizedFont *f, SizedFont *fb, const uint8_t *s, uint32_t len,
    bool force_base, bool forced_base_rtl, float *width_px, const Shaped **out_glyphs
) {
    if (!s || len == 0u) {
        *width_px = 0.0f;
        *out_glyphs = t->shaped;
        return 0u;
    }
    uint32_t fb_key = fb ? fb->key : 0u;
    uint8_t base_mode = force_base ? (forced_base_rtl ? 2u : 1u) : 0u;
    bool cacheable = len <= SHAPE_CACHE_MAX_BYTES;
    uint64_t key_hash = 0uLL;
    ShapeEntry *victim = NULL;
    if (cacheable) {
        key_hash = hash_shape_key(f->key, fb_key, base_mode, s, len);
        ShapeEntry *set = &t->shapes[(key_hash & (SHAPE_CACHE_SETS - 1u)) * SHAPE_CACHE_WAYS];
        for (uint32_t way = 0; way < SHAPE_CACHE_WAYS; way++) {
            if (set[way].used && set[way].hash == key_hash && set[way].font_key == f->key &&
                set[way].fb_key == fb_key && set[way].base_mode == base_mode && set[way].byte_len == len &&
                memcmp(shape_entry_bytes(&set[way]), s, (size_t)len) == 0) {
                set[way].last_use = ++t->clock;
                *width_px = set[way].width_px;
                *out_glyphs = set[way].glyph_count > 0u ? shape_entry_glyphs(&set[way]) : t->shaped;
                return set[way].glyph_count;
            }
            if (!set[way].used) {
                if (!victim || victim->used) victim = &set[way];
            } else if (!victim || (victim->used && set[way].last_use < victim->last_use)) {
                victim = &set[way];
            }
        }
    }
    bool any_emoji = ui_emoji_any(s, len);
    bool cut = false;
    uint32_t n = 0u, cap = t->shaped_cap;
    float w = 0.0f;
    bool need_bidi = (force_base && forced_base_rtl) || ui_bidi_has_rtl(s, len);
    if (!need_bidi) {
        shape_segment(t, f, fb, f, FROM_OWN, s, len, 0u, len, false, false, any_emoji, &n, &cap, &w, &cut);
    } else {
        UiBidiRun stack_runs[UI_BIDI_STACK_RUNS];
        UiBidiRun *runs = stack_runs;
        uint32_t nruns = ui_bidi_visual_runs_with_base(s, len, force_base, forced_base_rtl, stack_runs, UI_BIDI_STACK_RUNS, &runs);
        for (uint32_t ri = 0u; ri < nruns; ri++) {
            shape_bidi_run(t, f, fb, s, len, &runs[ri], any_emoji, &n, &cap, &w, &cut);
        }
        if (runs != stack_runs) free(runs);
    }
    *width_px = w;
    if (cacheable && victim && n <= SHAPE_CACHE_MAX_GLYPHS && !cut) {
        size_t glyph_bytes = (size_t)n * sizeof(Shaped);
        size_t total = glyph_bytes + (size_t)len;
        void *raw = malloc(total);
        if (raw) {
            if (n > 0u) memcpy(raw, t->shaped, glyph_bytes);
            memcpy((uint8_t *)raw + glyph_bytes, s, (size_t)len);
            free(victim->buf);
            *victim = (ShapeEntry){
                .hash = key_hash, .last_use = ++t->clock,
                .font_key = f->key, .fb_key = fb_key,
                .byte_len = len, .glyph_count = n, .width_px = w,
                .buf = raw, .base_mode = base_mode, .used = true,
            };
            *out_glyphs = n > 0u ? shape_entry_glyphs(victim) : t->shaped;
            return n;
        }
    }
    *out_glyphs = t->shaped;
    return n;
}

static uint32_t shape(UiText *t, SizedFont *f, SizedFont *fb, const uint8_t *s, uint32_t len, float *width_px, const Shaped **out_glyphs) {
    return shape_with_base(t, f, fb, s, len, false, false, width_px, out_glyphs);
}

typedef struct {
    blood_f16x4 color;
    uint32_t    clip_ix;
    GlyphInst  *out;
    uint32_t    n;
    uint32_t    cap;
    // The run's TextRun.shift in pixels and its TextRun.loose: zero for a run at rest.
    float       shift_x, shift_y, loose, zoom, zoom_y;
} Emit;

static inline __attribute__((always_inline)) void emit(UiText *t, Emit *em, SizedFont *f, bool emoji, uint32_t gid, float gx, float base_px, float dy) {
    if (em->n >= em->cap || !isfinite(gx) || !isfinite(base_px) || !isfinite(dy)) return;
    // A picture is on whole pixels: between them it would be blurred.
    bool single_bin = emoji || (f->key & 0xFFFFu) > GLYPH_SINGLE_BIN_PX * 4u;
    float fl = single_bin ? roundf(gx) : floorf(gx);
    uint32_t subbin = single_bin ? 0u : ((uint32_t)floorf((gx - fl) * 4.0f) & 3u);
    const GlyphEntry *e = raster(t, f, emoji, gid, subbin);
    if (!e || e->w == 0 || e->h == 0) return;
    float inv = 1.0f / (float)UI_ATLAS_DIM;
    GlyphInst *g = &em->out[em->n++];
    // At rest a glyph is the raster of its quarter-pixel bin on a whole pixel, and its baseline is
    // on a whole pixel. A run in motion is that same raster moved by its shift, between pixels
    // (glyph_fs), plus the share of the rest's rounding it has let go of.
    float snap_y = roundf(base_px - dy);
    g->pos = (blood_f32x2){ fl + (float)e->bx, snap_y - (float)e->by };
    if (em->shift_x != 0.0f || em->shift_y != 0.0f || em->loose != 0.0f) {
        g->pos = (blood_f32x2){
            g->pos[0] + em->shift_x + em->loose * (gx - fl - 0.25f * (float)subbin),
            g->pos[1] + em->shift_y + em->loose * (base_px - dy - snap_y),
        };
    }
    if (em->zoom != 1.0f || em->zoom_y != 1.0f) {
        g->pos = (blood_f32x2){ g->pos[0] * em->zoom, g->pos[1] * em->zoom_y };
    }
    g->color = em->color;
    g->size = (blood_f16x2){ (_Float16)(e->w * em->zoom), (_Float16)(e->h * em->zoom_y) };
    g->uv_pos = (blood_f16x2){ (_Float16)((float)e->x * inv), (_Float16)((float)e->y * inv) };
    g->uv_size = (blood_f16x2){ (_Float16)((float)e->w * inv), (_Float16)((float)e->h * inv) };
    // Both polarities at once mean a picture: glyph_fs takes its colours, and of the run its alpha.
    g->clip_ix = emoji ? em->clip_ix | (3u << 30) : em->clip_ix;
}

// Apart, so that letters don't pay for the pictures.
static void emit_glyph(UiText *t, Emit *em, SizedFont *f, uint32_t gid, float gx, float base_px, float dy) {
    emit(t, em, f, false, gid, gx, base_px, dy);
}

static void emit_picture(UiText *t, Emit *em, SizedFont *f, uint32_t gid, float gx, float base_px, float dy) {
    emit(t, em, f, true, gid, gx, base_px, dy);
}

// Shaped glyphs [i0, i1) from pen x_px on the baseline base_px.
static void emit_range(UiText *t, Emit *em, SizedFont *f, SizedFont *fb, const Shaped *shaped, uint32_t i0, uint32_t i1, float x_px, float base_px) {
    float pen = x_px;
    for (uint32_t i = i0; i < i1; i++) {
        const Shaped *g = &shaped[i];
        SizedFont *own = g->from == FROM_FALLBACK ? fb : g->from >= FROM_SYMBOLS ? get_font_px(t, SYMBOL_SLOT + g->from - FROM_SYMBOLS, f->key & 0xFFFFu) : f;
        if (g->from == FROM_EMOJI) emit_picture(t, em, f, g->gid, pen + g->dx, base_px, g->dy);
        else if (own) emit_glyph(t, em, own, g->gid, pen + g->dx, base_px, g->dy);
        pen += g->adv;
    }
}

static void emit_line(UiText *t, Emit *em, SizedFont *f, SizedFont *fb, const uint8_t *s, uint32_t len, const TextRun *tr) {
    float sc = t->scale;
    float box_x = tr->rect[0] * sc, box_w = tr->rect[2] * sc;
    float tw = 0.0f;
    const Shaped *shaped = NULL;
    uint32_t n = shape(t, f, fb, s, len, &tw, &shaped);
    uint32_t keep = n;
    uint32_t ell = 0;
    if (tw > (tr->rect[2] + 1.0f) * sc && tr->rect[2] > 20.0f) {
        // Too wide: as many glyphs as fit beside an ellipsis, then the ellipsis.
        float ell_adv = 0.0f;
        ell = FT_Get_Char_Index(f->ft, 0x2026u);
        if (ell && FT_Load_Glyph(f->ft, ell, FT_LOAD_DEFAULT | FT_LOAD_TARGET_LIGHT) == 0) ell_adv = (float)f->ft->glyph->advance.x / 64.0f;
        float w = 0.0f;
        keep = 0;
        while (keep < n && w + shaped[keep].adv <= box_w - ell_adv) w += shaped[keep++].adv;
        tw = w + ell_adv;
    }
    float ox = box_x;
    uint8_t al = tr->align & 0x03u;
    if (al == 1 && tw < box_w) ox += (box_w - tw) * 0.5f;
    else if (al == 2 && tw < box_w) ox += box_w - tw;
    float base = ((tr->align & UI_RUN_TRIM_CAP) != 0u && f->cap_px > 0.0f)
        ? (tr->rect[1] * sc + (tr->rect[3] * sc + f->cap_px) * 0.5f)
        : (tr->rect[1] * sc + (tr->rect[3] * sc + f->ascent_px - f->descent_px) * 0.5f);
    emit_range(t, em, f, fb, shaped, 0, keep, ox, base);
    if (keep < n && ell) {
        float pen = ox;
        for (uint32_t i = 0; i < keep; i++) pen += shaped[i].adv;
        emit_glyph(t, em, f, ell, pen, base, 0.0f);
    }
}

// A run taller than 2.2 lines: each paragraph wrapped greedily at its spaces.
// Paragraphs with RTL break in logical order first and run UAX #9 L1/L2 per wrapped line
// (preserving the paragraph base direction) so line 0 holds the first logical words.
static void emit_wrapped(UiText *t, Emit *em, SizedFont *f, SizedFont *fb, const uint8_t *s, uint32_t len, const TextRun *tr) {
    float sc = t->scale;
    float box_x = tr->rect[0] * sc, box_w = tr->rect[2] * sc;
    float bottom = (tr->rect[1] + tr->rect[3]) * sc;
    float pitch = f->line_px;
    float base = tr->rect[1] * sc + pitch - f->descent_px;
    uint32_t lines = 0;
    uint32_t p0 = 0;
    while (p0 <= len) {
        uint32_t p1 = p0;
        while (p1 < len && s[p1] != '\n') p1++;
        uint32_t plen = p1 - p0;
        if (plen > 0u && ui_bidi_has_rtl(s + p0, plen)) {
            const uint8_t *para = s + p0;
            bool para_rtl = ui_bidi_para_base_rtl(para, plen);
            float space_w = 0.0f;
            const Shaped *sp_g = NULL;
            (void)shape(t, f, fb, (const uint8_t *)" ", 1u, &space_w, &sp_g);
            uint32_t lstart = 0u;
            uint32_t carry_s = UINT32_MAX, carry_e = 0u;
            float carry_w = 0.0f;
            while (lstart < plen) {
                if (base + f->descent_px > bottom + 0.5f || lines >= MAX_LINES) return;
                float line_w = 0.0f;
                uint32_t fit = lstart;
                uint32_t scan = lstart;
                uint32_t first_word_end = plen;
                while (scan < plen) {
                    uint32_t sp_start = scan;
                    while (scan < plen && para[scan] == ' ') scan++;
                    float sp_add = (float)(scan - sp_start) * space_w;
                    if (scan >= plen) {
                        if (fit == lstart || line_w + sp_add <= box_w) fit = plen;
                        break;
                    }
                    uint32_t w_start = scan;
                    uint32_t w_end = scan;
                    while (w_end < plen && para[w_end] != ' ') w_end++;
                    if (first_word_end == plen) first_word_end = w_end;
                    uint32_t w_len = w_end - w_start;
                    float ww = 0.0f;
                    bool word_fits = true;
                    if (carry_s == w_start && carry_e == w_end) {
                        ww = carry_w;
                        word_fits = (line_w + sp_add + ww <= box_w);
                    } else if (w_len <= 128u) {
                        const Shaped *wg = NULL;
                        (void)shape_with_base(t, f, fb, para + w_start, w_len, true, para_rtl, &ww, &wg);
                        word_fits = (line_w + sp_add + ww <= box_w);
                    } else {
                        uint32_t cs = w_start;
                        while (cs < w_end) {
                            uint32_t ce = ui_bidi_utf8_chunk_end(para, w_end, cs, 128u);
                            float cw = 0.0f;
                            const Shaped *cg = NULL;
                            (void)shape_with_base(t, f, fb, para + cs, ce - cs, true, para_rtl, &cw, &cg);
                            ww += cw;
                            if (line_w + sp_add + ww > box_w) {
                                word_fits = false;
                                break;
                            }
                            cs = ce;
                        }
                    }
                    if (word_fits) {
                        line_w += sp_add + ww;
                        fit = w_end;
                        scan = w_end;
                        carry_s = UINT32_MAX;
                    } else {
                        if (w_len <= 128u) {
                            carry_s = w_start;
                            carry_e = w_end;
                            carry_w = ww;
                        } else {
                            carry_s = UINT32_MAX;
                        }
                        break;
                    }
                }
                uint32_t lend = fit;
                uint32_t next = fit;
                if (fit > lstart) {
                    if (fit < plen && para[fit] == ' ') next = fit + 1u;
                } else {
                    // Single word wider than box_w (or > 128 bytes): advance in bounded <= 128-byte
                    // UTF-8 chunks and binary-search only the overflowing chunk (O(N_visible)).
                    uint32_t limit = first_word_end > lstart ? first_word_end : plen;
                    uint32_t c_start = lstart;
                    float accum = 0.0f;
                    while (c_start < limit && para[c_start] == ' ') {
                        if (c_start > lstart && accum + space_w > box_w) break;
                        accum += space_w;
                        c_start++;
                    }
                    uint32_t best = c_start;
                    while (c_start < limit) {
                        uint32_t c_end = ui_bidi_utf8_chunk_end(para, limit, c_start, 128u);
                        float cw = 0.0f;
                        const Shaped *cg = NULL;
                        (void)shape_with_base(t, f, fb, para + c_start, c_end - c_start, true, para_rtl, &cw, &cg);
                        if (accum + cw <= box_w) {
                            accum += cw;
                            best = c_end;
                            c_start = c_end;
                            continue;
                        }
                        uint32_t offs[129];
                        uint32_t noffs = 0u;
                        uint32_t p = c_start;
                        while (p < c_end && noffs < 128u) {
                            offs[noffs++] = p;
                            uint32_t np = c_end;
                            (void)ui_bidi_decode_utf8(para, c_end, p, &np);
                            p = np > p ? np : (p + 1u);
                        }
                        offs[noffs] = c_end;
                        uint32_t lo = 0u, hi = noffs;
                        while (hi - lo > 1u) {
                            uint32_t mid = (lo + hi) / 2u;
                            float mw = 0.0f;
                            const Shaped *mg = NULL;
                            (void)shape_with_base(t, f, fb, para + c_start, offs[mid] - c_start, true, para_rtl, &mw, &mg);
                            if (accum + mw <= box_w) lo = mid;
                            else hi = mid;
                        }
                        if (c_start == lstart && lo == 0u && noffs > 0u) lo = 1u;
                        best = offs[lo];
                        break;
                    }
                    lend = best > lstart ? best : ui_bidi_utf8_chunk_end(para, plen, lstart, 1u);
                    next = (lend < plen && para[lend] == ' ') ? (lend + 1u) : lend;
                    carry_s = UINT32_MAX;
                }
                float lw = 0.0f;
                const Shaped *lg = NULL;
                uint32_t ln = shape_with_base(t, f, fb, para + lstart, lend - lstart, true, para_rtl, &lw, &lg);
                emit_range(t, em, f, fb, lg, 0u, ln, box_x, base);
                lines++;
                base += pitch;
                lstart = next;
            }
        } else {
            float pw = 0.0f;
            const Shaped *shaped = NULL;
            uint32_t n = plen > 0u ? shape(t, f, fb, s + p0, plen, &pw, &shaped) : 0u;
            uint32_t start = 0;
            do {
                if (base + f->descent_px > bottom + 0.5f || lines >= MAX_LINES) return;
                float w = 0.0f;
                uint32_t i = start, brk = UINT32_MAX;
                while (i < n) {
                    float a = shaped[i].adv;
                    bool space = s[p0 + shaped[i].cluster] == ' ';
                    if (w + a > box_w && i > start) {
                        // HostText.wrap consumes the first space if none in this run fit.
                        if (space && brk != i - 1u) brk = i;
                        break;
                    }
                    if (space) brk = i;
                    w += a;
                    i++;
                }
                uint32_t end = i, next = i;
                if (i < n && brk != UINT32_MAX && brk > start) { end = brk; next = brk + 1; }
                emit_range(t, em, f, fb, shaped, start, end, box_x, base);
                lines++;
                base += pitch;
                start = next;
            } while (start < n);
        }
        if (p1 >= len) break;
        p0 = p1 + 1;
    }
}

uint32_t ui_text_shape(
    UiText *t,
    const TextRun *runs, uint32_t run_count,
    const uint8_t *text_bytes, uint64_t text_len,
    bool overlay,
    GlyphInst *out, uint32_t start, uint32_t cap,
    ClipRect *clips, uint32_t *clip_count, uint32_t clip_cap, uint32_t frame_clips
) {
    return ui_text_shape_band(t, runs, run_count, text_bytes, text_len, overlay,
        out, start, cap, clips, clip_count, clip_cap, frame_clips, -1);
}

uint32_t ui_text_shape_band(
    UiText *t,
    const TextRun *runs, uint32_t run_count,
    const uint8_t *text_bytes, uint64_t text_len,
    bool overlay,
    GlyphInst *out, uint32_t start, uint32_t cap,
    ClipRect *clips, uint32_t *clip_count, uint32_t clip_cap, uint32_t frame_clips,
    int32_t want_band
) {
    if (!t || !runs || !text_bytes || !out || want_band > (int32_t)UI_MAX_DRAW_BAND) return 0;
    Emit em = { .out = out, .n = start, .cap = cap };
    for (uint32_t i = 0; i < run_count; i++) {
        const TextRun *tr = &runs[i];
        if (((tr->align & UI_RUN_OVERLAY) != 0) != overlay) continue;
        if (want_band >= 0 && ui_run_band(tr) != (uint32_t)want_band) continue;
        // size_milli == 0 encodes a non-positive/NaN/Inf point size: draw zero pixels.
        if (tr->size_milli == 0u) continue;
        if (tr->byte_len == 0 || (uint64_t)tr->byte_off + (uint64_t)tr->byte_len > text_len) continue;
        if (!isfinite(tr->rect[0]) || !isfinite(tr->rect[1]) || !isfinite(tr->rect[2]) || !isfinite(tr->rect[3])) continue;
        if (!(tr->rect[2] > 1.0f) || !(tr->rect[3] > 1.0f) || tr->rgba[3] == 0) continue;

        // A run in motion is drawn TextRun.shift points from its rect.
        float shift_x = isfinite(tr->shift[0]) ? tr->shift[0] : 0.0f;
        float shift_y = isfinite(tr->shift[1]) ? tr->shift[1] : 0.0f;
        em.shift_x = shift_x * t->scale;
        em.shift_y = shift_y * t->scale;
        em.loose = isfinite(tr->loose) ? fminf(fmaxf(tr->loose, 0.0f), 1.0f) : 0.0f;

        bool clip_indexed = (tr->align & UI_RUN_CLIP_INDEX) != 0u;
        bool banded = (tr->align & (UI_RUN_BANDED | UI_RUN_CLIP_INDEX)) == (UI_RUN_BANDED | UI_RUN_CLIP_INDEX);
        ClipRect ref_clip = { { 0.0f, 0.0f, 0.0f, 0.0f }, { 0.0f, 0.0f, 0.0f, 0.0f } };
        bool has_ref = false;
        // Glyphs are clipped to the run's rect, where it is drawn, cut by its clip when it has one.
        float cx = tr->rect[0] + shift_x, cy = tr->rect[1] + shift_y, cw = tr->rect[2], ch = tr->rect[3];
        if (clip_indexed) {
            uint32_t ref_ix = 0u;
            memcpy(&ref_ix, &tr->clip, sizeof(ref_ix));
            if (!(banded && ref_ix == UI_NO_CLIP)) {
                if (!clips || ref_ix >= frame_clips || ref_ix >= clip_cap) continue;
                ref_clip = clips[ref_ix];
                if (!isfinite(ref_clip.rect[0]) || !isfinite(ref_clip.rect[1]) ||
                    !isfinite(ref_clip.rect[2]) || !isfinite(ref_clip.rect[3])) continue;
                if (ref_clip.rect[0] != 0.0f || ref_clip.rect[1] != 0.0f || ref_clip.rect[2] != 0.0f || ref_clip.rect[3] != 0.0f) {
                    float x0 = fmaxf(cx, ref_clip.rect[0]), y0 = fmaxf(cy, ref_clip.rect[1]);
                    float x1 = fminf(cx + cw, ref_clip.rect[0] + ref_clip.rect[2]), y1 = fminf(cy + ch, ref_clip.rect[1] + ref_clip.rect[3]);
                    cx = x0; cy = y0; cw = fmaxf(0.0f, x1 - x0); ch = fmaxf(0.0f, y1 - y0);
                    has_ref = true;
                }
            }
        } else if (tr->clip[0] != 0.0f || tr->clip[1] != 0.0f || tr->clip[2] != 0.0f || tr->clip[3] != 0.0f) {
            if (!isfinite(tr->clip[0]) || !isfinite(tr->clip[1]) ||
                !isfinite(tr->clip[2]) || !isfinite(tr->clip[3])) continue;
            float x0 = fmaxf(cx, tr->clip[0]), y0 = fmaxf(cy, tr->clip[1]);
            float x1 = fminf(cx + cw, tr->clip[0] + tr->clip[2]), y1 = fminf(cy + ch, tr->clip[1] + tr->clip[3]);
            cx = x0; cy = y0; cw = fmaxf(0.0f, x1 - x0); ch = fmaxf(0.0f, y1 - y0);
        }
        if (!isfinite(cx) || !isfinite(cy) || !(cw > 0.5f) || !(ch > 0.5f)) continue;
        // Every text run requires a clip slot; fail closed (drop) when the clip table is full.
        if (!clips || !clip_count || *clip_count >= clip_cap) continue;
        SizedFont *fb = get_font(t, FALLBACK_SLOT, tr->size_milli);
        SizedFont *f = get_font(t, tr->face, tr->size_milli);
        if (!f) continue;
        uint32_t slot = (*clip_count)++;
        float clip_y = cy, clip_h = ch;
        uint32_t clip_ix = slot;
        bool has_fade_rect = clip_indexed
            ? (has_ref && ref_clip.rect[2] > 0.0f && ref_clip.rect[3] > 0.0f)
            : (tr->clip[2] > 0.0f && tr->clip[3] > 0.0f);
        if (isfinite(tr->fade_y) && tr->fade_y > 0.0f && has_fade_rect) {
            uint32_t feather = (uint32_t)lrintf(fminf(255.0f, tr->fade_y) * 64.0f) & 0x3FFFu;
            clip_ix |= feather << 16;
            clip_y = clip_indexed ? ref_clip.rect[1] : tr->clip[1];
            clip_h = clip_indexed ? ref_clip.rect[3] : tr->clip[3];
        }
        if (has_ref) {
            clips[slot] = ui_clip_intersect_aabb(ref_clip, cx, clip_y, cw, clip_h);
        } else {
            clips[slot] = (ClipRect){
                .rect = { cx, clip_y, cw, clip_h },
                .radii = { 0.0f, 0.0f, 0.0f, 0.0f },
            };
        }
        uint32_t pol = (tr->align & UI_RUN_ON_LIGHT) ? 1u : ((tr->align & UI_RUN_ON_DARK) ? 2u : 0u);
        em.clip_ix = clip_ix | (pol << 30);
        float a = (float)tr->rgba[3] / 255.0f;
        em.color = (blood_f16x4){
            (_Float16)(srgb_to_lin(tr->rgba[0]) * a), (_Float16)(srgb_to_lin(tr->rgba[1]) * a),
            (_Float16)(srgb_to_lin(tr->rgba[2]) * a), (_Float16)a,
        };
        // Making f may have evicted fb; the fallback is optional, so look it up once more.
        if (fb && !fb->used) fb = get_font(t, FALLBACK_SLOT, tr->size_milli);
        if (fb == f) fb = NULL;
        const uint8_t *s = text_bytes + tr->byte_off;
        em.zoom = ui_run_scale(tr);
        em.zoom_y = ui_run_scale_y(tr, em.zoom);
        TextRun natural;
        if (em.zoom != 1.0f || em.zoom_y != 1.0f) {
            natural = ui_natural_run_xy(tr, em.zoom, em.zoom_y);
            tr = &natural;
            em.loose = 1.0f;
            em.shift_x /= em.zoom;
            em.shift_y /= em.zoom_y;
        }
        float size_pt = (float)tr->size_milli / 16.0f;
        if ((tr->align & UI_RUN_TRIM_CAP) == 0u && tr->rect[3] > size_pt * 2.2f) emit_wrapped(t, &em, f, fb, s, tr->byte_len, tr);
        else emit_line(t, &em, f, fb, s, tr->byte_len, tr);
    }
    return em.n - start;
}

bool ui_text_take_dirty(UiText *t, uint32_t *y0, uint32_t *y1) {
    if (!t || t->dirty_y1 <= t->dirty_y0) return false;
    *y0 = t->dirty_y0;
    *y1 = t->dirty_y1 > UI_ATLAS_DIM ? UI_ATLAS_DIM : t->dirty_y1;
    t->dirty_y0 = UI_ATLAS_DIM;
    t->dirty_y1 = 0;
    return true;
}

const uint8_t *ui_text_atlas(const UiText *t) {
    return t ? t->atlas : NULL;
}

// Matches ui.engine.size_pt_to_milli in pkg/ui/gpu/abi.blood for finite sizes; invalid/non-finite sizes return 0.
static uint16_t ft_size_milli(float size_pt) {
    if (!(size_pt > 0.0f) || !isfinite(size_pt)) return 0u;
    if (size_pt >= 4095.9375f) return 65535u;
    long long sm = llround((double)size_pt * 16.0);
    if (sm < 1) sm = 1;
    return (uint16_t)sm;
}

bool ui_text_font_metrics(UiText *t, float size_pt, uint32_t face, float out[4]) {
    if (!t || !out) return false;
    uint16_t sm = ft_size_milli(size_pt);
    if (sm == 0u) return false;
    // Clamp out-of-range face slots to 0 so face == UI_FACE_SLOTS never selects FALLBACK_SLOT.
    uint32_t slot = face < UI_FACE_SLOTS ? face : 0u;
    SizedFont *f = get_font(t, slot, sm);
    if (!f) return false;
    float sc = (isfinite(t->scale) && t->scale > 0.0f) ? t->scale : 1.0f;
    float asc = f->ascent_px / sc;
    float desc = fmaxf(f->descent_px / sc, 0.0f);
    float line = fmaxf(f->line_px / sc, asc + desc);
    float lead = fmaxf(line - asc - desc, 0.0f);
    float cap = fmaxf(f->cap_px / sc, 0.0f);
    if (!isfinite(asc) || !(asc > 0.0f) || !isfinite(desc) || !isfinite(lead) || !isfinite(cap)) {
        return false;
    }
    out[0] = asc;
    out[1] = desc;
    out[2] = lead;
    out[3] = cap;
    return true;
}

#else
#include <errno.h>

UiText *ui_text_create(float scale) {
    (void)scale;
    errno = ENOSYS;
    return NULL;
}

void ui_text_destroy(UiText *t) {
    (void)t;
}

void ui_text_set_scale(UiText *t, float scale) {
    (void)t; (void)scale;
}

bool ui_text_begin_frame(UiText *t) {
    (void)t;
    return false;
}

bool ui_text_register_face(UiText *t, uint32_t face, const uint8_t *spec, uint64_t spec_len, uint32_t weight) {
    (void)t; (void)face; (void)spec; (void)spec_len; (void)weight;
    errno = ENOSYS;
    return false;
}

bool ui_text_register_face_bytes(UiText *t, uint32_t face, const uint8_t *bytes, uint64_t len, uint32_t weight) {
    (void)t; (void)face; (void)bytes; (void)len; (void)weight;
    errno = ENOSYS;
    return false;
}

uint32_t ui_text_shape(
    UiText *t,
    const TextRun *runs, uint32_t run_count,
    const uint8_t *text_bytes, uint64_t text_len,
    bool overlay,
    GlyphInst *out, uint32_t start, uint32_t cap,
    ClipRect *clips, uint32_t *clip_count, uint32_t clip_cap, uint32_t frame_clips
) {
    return ui_text_shape_band(t, runs, run_count, text_bytes, text_len, overlay,
        out, start, cap, clips, clip_count, clip_cap, frame_clips, -1);
}

uint32_t ui_text_shape_band(
    UiText *t,
    const TextRun *runs, uint32_t run_count,
    const uint8_t *text_bytes, uint64_t text_len,
    bool overlay,
    GlyphInst *out, uint32_t start, uint32_t cap,
    ClipRect *clips, uint32_t *clip_count, uint32_t clip_cap, uint32_t frame_clips,
    int32_t want_band
) {
    (void)t; (void)runs; (void)run_count; (void)text_bytes; (void)text_len;
    (void)overlay; (void)out; (void)start; (void)cap;
    (void)clips; (void)clip_count; (void)clip_cap; (void)frame_clips; (void)want_band;
    errno = ENOSYS;
    return 0;
}

bool ui_text_take_dirty(UiText *t, uint32_t *y0, uint32_t *y1) {
    (void)t; (void)y0; (void)y1;
    errno = ENOSYS;
    return false;
}

const uint8_t *ui_text_atlas(const UiText *t) {
    (void)t;
    errno = ENOSYS;
    return NULL;
}

bool ui_text_font_metrics(UiText *t, float size_pt, uint32_t face, float out[4]) {
    (void)t; (void)size_pt; (void)face; (void)out;
    errno = ENOSYS;
    return false;
}
#endif
