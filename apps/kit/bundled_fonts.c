/* The window's own typeface, in the program itself. Blood can't embed a file, clang can.
 * `ui` opens a typeface by its path, so each one is handed over as an anonymous file. */
#define _GNU_SOURCE
#include <stddef.h>
#include <stdint.h>
#include <sys/mman.h>
#include <unistd.h>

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

/* An open file that holds typeface `index` and stays open as long as the program runs,
 * the same one each time; -1 when there is none. */
int32_t zonda_kit_font_file(uint32_t index) {
    static int32_t open_files[sizeof files / sizeof files[0]];
    if (index >= sizeof files / sizeof files[0]) return -1;
    if (open_files[index] > 0) return open_files[index];
    int fd = memfd_create("zonda-ui-font", MFD_CLOEXEC);
    if (fd < 0) return -1;
    size_t done = 0;
    while (done < files[index].size) {
        ssize_t n = write(fd, files[index].data + done, files[index].size - done);
        if (n <= 0) { close(fd); return -1; }
        done += (size_t)n;
    }
    open_files[index] = fd;
    return fd;
}
