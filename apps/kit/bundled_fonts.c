/* The window's own typefaces (Hanken Grotesk + Piazzolla Medium), embedded directly via portable C23 #embed
 * and registered in-memory across Linux (FreeType), macOS (CoreText), and Windows (DirectWrite). */
#include <stddef.h>
#include <stdint.h>

extern uint64_t blood_ui_font_bytes(
    uint64_t host, uint64_t face, const uint8_t *bytes, uint64_t bytes_len, uint64_t weight
);

static const unsigned char regular[] = {
#embed "fonts/HankenGrotesk-Regular.ttf"
};
static const unsigned char medium[] = {
#embed "fonts/HankenGrotesk-Medium.ttf"
};
static const unsigned char semibold[] = {
#embed "fonts/HankenGrotesk-SemiBold.ttf"
};
static const unsigned char bold[] = {
#embed "fonts/HankenGrotesk-Bold.ttf"
};
static const unsigned char display_medium[] = {
#embed "fonts/Piazzolla-Medium.ttf"
};

static const struct { const unsigned char *data; size_t size; } files[] = {
    {regular, sizeof regular},
    {medium, sizeof medium},
    {semibold, sizeof semibold},
    {bold, sizeof bold},
    {display_medium, sizeof display_medium},
};

uint64_t zonda_kit_register_font(uint64_t host, uint64_t face, uint32_t index, uint64_t weight) {
    if (index >= sizeof files / sizeof files[0]) return 0uLL;
    return blood_ui_font_bytes(host, face, files[index].data, (uint64_t)files[index].size, weight);
}
