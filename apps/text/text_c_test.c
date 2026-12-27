// Standalone C23 sanitizer test suite for `apps/text/bundled_fonts.c` (and our patched
// `libzonda_harfbuzz.a` shaping of the embedded fonts under ASan+LSan+UBSan).
#include "bundled_fonts.c"

#include <stdint.h>
#include <stdio.h>
#include <string.h>

#define CHECK(cond) do { \
    if (!(cond)) { \
        fprintf(stderr, "FAIL %s:%d: %s\n", __FILE__, __LINE__, #cond); \
        return 1; \
    } \
} while (0)

typedef struct hb_blob_t hb_blob_t;
typedef struct hb_face_t hb_face_t;
typedef struct hb_font_t hb_font_t;
typedef struct hb_buffer_t hb_buffer_t;

extern hb_blob_t *zonda_hb_blob_create(const char *data, unsigned int length, int mode, void *user_data, void (*destroy)(void *));
extern void zonda_hb_blob_destroy(hb_blob_t *blob);
extern hb_face_t *zonda_hb_face_create(hb_blob_t *blob, unsigned int index);
extern unsigned int zonda_hb_face_get_glyph_count(const hb_face_t *face);
extern void zonda_hb_face_destroy(hb_face_t *face);
extern hb_font_t *zonda_hb_font_create(hb_face_t *face);
extern void zonda_hb_font_destroy(hb_font_t *font);
extern hb_buffer_t *zonda_hb_buffer_create(void);
extern void zonda_hb_buffer_destroy(hb_buffer_t *buffer);
extern void zonda_hb_buffer_add_utf8(hb_buffer_t *buffer, const char *text, int text_length, unsigned int item_offset, int item_length);
extern void zonda_hb_buffer_guess_segment_properties(hb_buffer_t *buffer);
extern void zonda_hb_shape(hb_font_t *font, hb_buffer_t *buffer, const void *features, unsigned int num_features);
extern const void *zonda_hb_buffer_get_glyph_infos(hb_buffer_t *buffer, unsigned int *length);
extern const void *zonda_hb_buffer_get_glyph_positions(hb_buffer_t *buffer, unsigned int *length);

static int check_shape_font(uint64_t ptr, uint64_t size, const char *sample) {
    CHECK(ptr != 0 && size > 12);
    const char *bytes = (const char *)(uintptr_t)ptr;
    // TrueType/OpenType magic: 0x00010000 or 'OTTO' or 'true'.
    CHECK((bytes[0] == 0x00 && bytes[1] == 0x01 && bytes[2] == 0x00 && bytes[3] == 0x00) ||
          memcmp(bytes, "OTTO", 4) == 0 || memcmp(bytes, "true", 4) == 0);

    // HB_MEMORY_MODE_READONLY == 1.
    hb_blob_t *blob = zonda_hb_blob_create(bytes, (unsigned int)size, 1, NULL, NULL);
    CHECK(blob != NULL);
    hb_face_t *face = zonda_hb_face_create(blob, 0);
    CHECK(face != NULL && zonda_hb_face_get_glyph_count(face) > 0);
    hb_font_t *font = zonda_hb_font_create(face);
    CHECK(font != NULL);

    hb_buffer_t *buf = zonda_hb_buffer_create();
    CHECK(buf != NULL);
    zonda_hb_buffer_add_utf8(buf, sample, -1, 0, -1);
    zonda_hb_buffer_guess_segment_properties(buf);
    zonda_hb_shape(font, buf, NULL, 0);

    unsigned int count = 0;
    const void *info = zonda_hb_buffer_get_glyph_infos(buf, &count);
    const void *pos = zonda_hb_buffer_get_glyph_positions(buf, &count);
    CHECK(count > 0 && info != NULL && pos != NULL);

    zonda_hb_buffer_destroy(buf);
    zonda_hb_font_destroy(font);
    zonda_hb_face_destroy(face);
    zonda_hb_blob_destroy(blob);
    return 0;
}

int main(void) {
    for (uint32_t i = 0; i < 6; i++) {
        uint64_t ptr = zonda_text_bundled_font(i);
        uint64_t size = zonda_text_bundled_font_size(i);
        CHECK(check_shape_font(ptr, size, "Zonda Studio 123 café — fi fl") == 0);
    }
    // Out-of-bounds indices return 0 cleanly.
    CHECK(zonda_text_bundled_font(6) == 0);
    CHECK(zonda_text_bundled_font_size(6) == 0);
    CHECK(zonda_text_bundled_font(UINT32_MAX) == 0);
    CHECK(zonda_text_bundled_font_size(UINT32_MAX) == 0);

    // Embedded COLRv1 emoji font.
    CHECK(check_shape_font(zonda_text_emoji_font(), zonda_text_emoji_font_size(), "😀🔥🚀") == 0);

    printf("text_c_test: PASS\n");
    return 0;
}
