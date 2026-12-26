/* The typefaces every Zonda has, in the program itself: sans, serif, and mono.
 * Blood can't embed a file, clang can. */
#include <stddef.h>
#include <stdint.h>

static const unsigned char sans[] = {
#embed "fonts/LiberationSans-Regular.ttf"
};
static const unsigned char sans_bold[] = {
#embed "fonts/LiberationSans-Bold.ttf"
};
static const unsigned char serif[] = {
#embed "fonts/LiberationSerif-Regular.ttf"
};
static const unsigned char serif_bold[] = {
#embed "fonts/LiberationSerif-Bold.ttf"
};
static const unsigned char mono[] = {
#embed "fonts/LiberationMono-Regular.ttf"
};
static const unsigned char mono_bold[] = {
#embed "fonts/LiberationMono-Bold.ttf"
};

static const struct { const unsigned char *data; size_t size; } files[] = {
    {sans, sizeof sans},   {sans_bold, sizeof sans_bold}, {serif, sizeof serif},
    {serif_bold, sizeof serif_bold}, {mono, sizeof mono}, {mono_bold, sizeof mono_bold},
};

uint64_t zonda_text_bundled_font(uint32_t index) {
    if (index >= sizeof(files) / sizeof(files[0])) return 0;
    return (uint64_t)(uintptr_t)files[index].data;
}
uint64_t zonda_text_bundled_font_size(uint32_t index) {
    if (index >= sizeof(files) / sizeof(files[0])) return 0;
    return files[index].size;
}

/* Noto Color Emoji 2.051 (COLRv1), for emojis in any font. fonts/Noto-COLRv1.ttf is
 * fonts/Noto-COLRv1.ttf of googlefonts/noto-emoji at v2.051, unchanged. */
static const unsigned char emoji[] = {
#embed "fonts/Noto-COLRv1.ttf"
};
uint64_t zonda_text_emoji_font(void) { return (uint64_t)(uintptr_t)emoji; }
uint64_t zonda_text_emoji_font_size(void) { return sizeof emoji; }
