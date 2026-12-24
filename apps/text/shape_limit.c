/* Shapes text for at most a given amount of work.
 *
 * HarfBuzz limits how long a text gets and how often rules change it, but not how many rules it tries,
 * nor how deep one of its functions calls itself. A font of a few kilobytes can keep it busy for
 * hours or use up the stack. So tools/fetch-harfbuzz has clang call `__sanitizer_cov_trace_pc_guard`
 * at every branch of the functions that apply a font's rules. That counts what HarfBuzz really does,
 * whatever the font does to cause it, and gives the same number each time. */
#include <setjmp.h>
#include <stddef.h>
#include <stdint.h>

typedef struct { int32_t direction; uint32_t script; uint64_t language; void *reserved1, *reserved2; } Properties;
extern uint64_t zonda_hb_font_get_face(uint64_t font);
extern const int *zonda_hb_font_get_var_coords_normalized(uint64_t font, unsigned *count);
extern void zonda_hb_font_set_var_coords_normalized(uint64_t font, const int *coords, unsigned count);
extern uint64_t zonda_hb_font_get_parent(uint64_t font);
extern int32_t zonda_hb_font_get_glyph_h_advance(uint64_t font, uint32_t glyph);
extern unsigned zonda_hb_ot_layout_table_get_lookup_count(uint64_t face, uint32_t table);
extern void zonda_hb_buffer_get_segment_properties(uint64_t buffer, Properties *out);
extern uint64_t zonda_hb_shape_plan_create_cached2(uint64_t face, const Properties *, const void *features, unsigned, const int *coords, unsigned, const void *shapers);
extern void zonda_hb_shape_plan_destroy(uint64_t plan);
extern void zonda_hb_shape(uint64_t font, uint64_t buffer, const void *features, unsigned count);

/* How much stack the rules may use. Those of real fonts need a few kilobytes. */
#define MOST_STACK (256 * 1024)

static _Thread_local struct {
    int64_t left;
    char *lowest;     /* As far down as the stack may go. */
    jmp_buf *give_up; /* NULL where HarfBuzz can't be left without losing memory. */
} work = {INT64_MAX, NULL, NULL};

void __sanitizer_cov_trace_pc_guard_init(uint32_t *start, uint32_t *stop) { (void)start, (void)stop; }
void __sanitizer_cov_trace_pc_guard(uint32_t *guard) {
    (void)guard;
    if (--work.left >= 0 && (char *)__builtin_frame_address(0) >= work.lowest) return;
    if (work.give_up) longjmp(*work.give_up, 1);
}

/* The advance of a varied glyph, which HarfBuzz may read from its whole outline. */
int32_t zonda_text_advance(uint64_t font, uint64_t data, uint32_t glyph, uint64_t user) {
    (void)data, (void)user;
    jmp_buf *give_up = work.give_up;
    work.give_up = NULL;
    int32_t advance = zonda_hb_font_get_glyph_h_advance(zonda_hb_font_get_parent(font), glyph);
    work.give_up = give_up;
    if (work.left < 0 && give_up) longjmp(*give_up, 1);
    return advance;
}

/* `hb_shape` without features. Returns the work it took, or -1 when that is over `most` and `buffer`
 * holds nothing useful. */
int64_t zonda_text_shape(uint64_t font, uint64_t buffer, int64_t most) {
    uint64_t face = zonda_hb_font_get_face(font);
    unsigned count = 0;
    const int *coords = zonda_hb_font_get_var_coords_normalized(font, &count);
    /* A varied font remembers what it has computed. Setting its coordinates again makes it forget, so
     * that the work does not depend on the texts before this one. */
    if (count) {
        zonda_hb_font_set_var_coords_normalized(zonda_hb_font_get_parent(font), coords, count);
        zonda_hb_font_set_var_coords_normalized(font, coords, count);
        coords = zonda_hb_font_get_var_coords_normalized(font, &count);
    }
    Properties properties;
    zonda_hb_buffer_get_segment_properties(buffer, &properties);
    /* Kept by the face, where `hb_shape` finds it. */
    uint64_t plan = zonda_hb_shape_plan_create_cached2(face, &properties, NULL, 0, coords, count, NULL);
    /* Every lookup is looked at once, even one that has nothing to do. */
    int64_t lookups = (int64_t)zonda_hb_ot_layout_table_get_lookup_count(face, 0x47535542 /* GSUB */)
        + zonda_hb_ot_layout_table_get_lookup_count(face, 0x47504f53 /* GPOS */);
    jmp_buf here;
    int64_t left;
    if (setjmp(here) == 0) {
        work.left = most - lookups;
        work.lowest = (char *)__builtin_frame_address(0) - MOST_STACK;
        work.give_up = &here;
        zonda_hb_shape(font, buffer, NULL, 0);
        left = work.left;
    } else {
        left = -1;
        /* Also gives back the reference that `hb_shape` held. */
        zonda_hb_shape_plan_destroy(plan);
    }
    work.give_up = NULL;
    work.lowest = NULL;
    work.left = INT64_MAX;
    zonda_hb_shape_plan_destroy(plan);
    return left < 0 ? -1 : most - left;
}
