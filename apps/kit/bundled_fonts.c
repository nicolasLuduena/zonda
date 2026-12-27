/* The window's own typeface, embedded directly in the binary via portable C23 #embed
 * and registered in-memory across Linux (FreeType), macOS (CoreText), and Windows (DirectWrite). */
#include <stddef.h>
#include <stdint.h>

extern uint64_t blood_ui_font_bytes(
    uint64_t host, uint64_t face, const uint8_t *bytes, uint64_t bytes_len, uint64_t weight
);

static const unsigned char regular[] = {
#embed "fonts/InstrumentSans-Regular.ttf"
};
static const unsigned char medium[] = {
#embed "fonts/InstrumentSans-Medium.ttf"
};
static const unsigned char semibold[] = {
#embed "fonts/InstrumentSans-SemiBold.ttf"
};
static const unsigned char bold[] = {
#embed "fonts/InstrumentSans-Bold.ttf"
};

static const struct { const unsigned char *data; size_t size; } files[] = {
    {regular, sizeof regular}, {medium, sizeof medium}, {semibold, sizeof semibold}, {bold, sizeof bold},
};

uint64_t zonda_kit_font_ptr(uint32_t index) {
    if (index >= sizeof files / sizeof files[0]) return 0uLL;
    return (uint64_t)(uintptr_t)files[index].data;
}

uint64_t zonda_kit_font_size(uint32_t index) {
    if (index >= sizeof files / sizeof files[0]) return 0uLL;
    return (uint64_t)files[index].size;
}

uint64_t zonda_kit_register_font(uint64_t host, uint64_t face, uint32_t index, uint64_t weight) {
    if (index >= sizeof files / sizeof files[0]) return 0uLL;
    return blood_ui_font_bytes(host, face, files[index].data, (uint64_t)files[index].size, weight);
}
