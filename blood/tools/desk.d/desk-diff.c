// desk-diff: fast PNG image comparator with tolerance and visual diff output.
//
// Usage: desk-diff A.png B.png [DIFF.png] [--channel N] [--tolerance FRAC]
// Prints JSON summary to stdout. Exits 0 if within tolerance, 1 if different, 2 on error.
#include <math.h>
#include <png.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

struct Img {
    uint32_t w, h;
    uint8_t *rgb;
};

static int read_png(const char *path, struct Img *out) {
    memset(out, 0, sizeof *out);
    FILE *fp = fopen(path, "rb");
    if (!fp) return -1;
    png_structp png = png_create_read_struct(PNG_LIBPNG_VER_STRING, NULL, NULL, NULL);
    png_infop info = png ? png_create_info_struct(png) : NULL;
    png_bytep *volatile rows = NULL;
    if (!png || !info || setjmp(png_jmpbuf(png))) {
        if (png) png_destroy_read_struct(&png, info ? &info : NULL, NULL);
        fclose(fp);
        free(rows);
        free(out->rgb);
        out->rgb = NULL;
        return -1;
    }
    png_init_io(png, fp);
    png_read_info(png, info);
    uint32_t w = png_get_image_width(png, info);
    uint32_t h = png_get_image_height(png, info);
    int ctype = png_get_color_type(png, info);
    int depth = png_get_bit_depth(png, info);

    if (depth == 16) png_set_strip_16(png);
    if (ctype == PNG_COLOR_TYPE_PALETTE) png_set_palette_to_rgb(png);
    if (ctype == PNG_COLOR_TYPE_GRAY && depth < 8) png_set_expand_gray_1_2_4_to_8(png);
    if (png_get_valid(png, info, PNG_INFO_tRNS)) png_set_tRNS_to_alpha(png);
    if (ctype == PNG_COLOR_TYPE_GRAY || ctype == PNG_COLOR_TYPE_GRAY_ALPHA) png_set_gray_to_rgb(png);
    png_set_strip_alpha(png);
    png_read_update_info(png, info);

    size_t rowbytes = png_get_rowbytes(png, info);
    int channels = png_get_channels(png, info);
    if (w == 0 || h == 0 || channels != 3 || rowbytes != (size_t)w * 3 || h > SIZE_MAX / rowbytes) {
        png_destroy_read_struct(&png, &info, NULL);
        fclose(fp);
        return -1;
    }

    out->w = w;
    out->h = h;
    out->rgb = malloc((size_t)h * rowbytes);
    rows = malloc((size_t)h * sizeof(png_bytep));
    if (!out->rgb || !rows) {
        free(rows);
        free(out->rgb);
        out->rgb = NULL;
        png_destroy_read_struct(&png, &info, NULL);
        fclose(fp);
        return -1;
    }
    for (uint32_t y = 0; y < h; y++) rows[y] = out->rgb + (size_t)y * rowbytes;
    png_read_image(png, rows);
    free(rows);
    rows = NULL;
    png_destroy_read_struct(&png, &info, NULL);
    fclose(fp);
    return 0;
}

static int write_png(const char *path, const uint8_t *rgb, uint32_t w, uint32_t h) {
    FILE *fp = fopen(path, "wb");
    if (!fp) return -1;
    png_structp png = png_create_write_struct(PNG_LIBPNG_VER_STRING, NULL, NULL, NULL);
    png_infop info = png ? png_create_info_struct(png) : NULL;
    if (!png || !info || setjmp(png_jmpbuf(png))) {
        if (png) png_destroy_write_struct(&png, info ? &info : NULL);
        fclose(fp);
        return -1;
    }
    png_init_io(png, fp);
    png_set_IHDR(png, info, w, h, 8, PNG_COLOR_TYPE_RGB, PNG_INTERLACE_NONE,
                 PNG_COMPRESSION_TYPE_DEFAULT, PNG_FILTER_TYPE_DEFAULT);
    png_set_compression_level(png, 3);
    png_write_info(png, info);
    for (uint32_t y = 0; y < h; y++) png_write_row(png, (png_const_bytep)(rgb + (size_t)y * w * 3));
    png_write_end(png, NULL);
    png_destroy_write_struct(&png, &info);
    fclose(fp);
    return 0;
}

int main(int argc, char **argv) {
    if (argc < 3) {
        fprintf(stderr, "usage: desk-diff A.png B.png [DIFF.png] [--channel N] [--tolerance FRAC]\n");
        return 2;
    }
    const char *path_a = argv[1];
    const char *path_b = argv[2];
    const char *path_diff = NULL;
    int chan_tol = 4;
    double frac_tol = 0.005;

    for (int i = 3; i < argc; i++) {
        if (strcmp(argv[i], "--channel") == 0 && i + 1 < argc) {
            chan_tol = atoi(argv[++i]);
        } else if (strcmp(argv[i], "--tolerance") == 0 && i + 1 < argc) {
            frac_tol = atof(argv[++i]);
        } else if (!path_diff && argv[i][0] != '-') {
            path_diff = argv[i];
        }
    }

    struct Img a, b;
    if (read_png(path_a, &a) != 0) { fprintf(stderr, "desk-diff: cannot read %s\n", path_a); return 2; }
    if (read_png(path_b, &b) != 0) { free(a.rgb); fprintf(stderr, "desk-diff: cannot read %s\n", path_b); return 2; }

    uint32_t dw = a.w > b.w ? a.w : b.w;
    uint32_t dh = a.h > b.h ? a.h : b.h;
    uint8_t *diff = path_diff ? malloc((size_t)dw * dh * 3) : NULL;

    uint64_t total = (uint64_t)dw * dh;
    uint64_t changed = 0;
    int max_delta = 0;
    uint64_t sum_delta = 0;

    for (uint32_t y = 0; y < dh; y++) {
        for (uint32_t x = 0; x < dw; x++) {
            int in_a = (x < a.w && y < a.h);
            int in_b = (x < b.w && y < b.h);
            uint8_t *dp = diff ? (diff + ((size_t)y * dw + x) * 3) : NULL;
            if (!in_a || !in_b) {
                changed++;
                max_delta = 255;
                sum_delta += 255;
                if (dp) { dp[0] = 255; dp[1] = 0; dp[2] = 255; }
                continue;
            }
            const uint8_t *pa = a.rgb + ((size_t)y * a.w + x) * 3;
            const uint8_t *pb = b.rgb + ((size_t)y * b.w + x) * 3;
            int dr = abs((int)pa[0] - (int)pb[0]);
            int dg = abs((int)pa[1] - (int)pb[1]);
            int db = abs((int)pa[2] - (int)pb[2]);
            int d = dr > dg ? (dr > db ? dr : db) : (dg > db ? dg : db);
            if (d > max_delta) max_delta = d;
            sum_delta += (uint64_t)d;
            if (d > chan_tol) {
                changed++;
                if (dp) {
                    int boost = 140 + (d * 115) / 255;
                    dp[0] = (uint8_t)(boost > 255 ? 255 : boost);
                    dp[1] = 20;
                    dp[2] = (uint8_t)(80 + (d * 120) / 255);
                }
            } else if (dp) {
                // Dim matching background to 35% brightness so differences pop visually.
                dp[0] = (uint8_t)((pb[0] * 90) / 255);
                dp[1] = (uint8_t)((pb[1] * 90) / 255);
                dp[2] = (uint8_t)((pb[2] * 90) / 255);
            }
        }
    }

    if (diff && path_diff) {
        write_png(path_diff, diff, dw, dh);
    }

    double frac = total ? ((double)changed / (double)total) : 0.0;
    double mean_d = total ? ((double)sum_delta / (double)total) : 0.0;
    int size_match = (a.w == b.w && a.h == b.h);
    int match = size_match && (frac <= frac_tol);

    printf("{\"match\":%s,\"size_match\":%s,\"a_size\":[%u,%u],\"b_size\":[%u,%u],"
           "\"changed_pixels\":%llu,\"total_pixels\":%llu,\"changed_fraction\":%.6f,"
           "\"max_channel_diff\":%d,\"mean_channel_diff\":%.3f,\"channel_tol\":%d,\"tolerance\":%.6f}\n",
           match ? "true" : "false", size_match ? "true" : "false",
           a.w, a.h, b.w, b.h,
           (unsigned long long)changed, (unsigned long long)total, frac,
           max_delta, mean_d, chan_tol, frac_tol);

    free(diff);
    free(a.rgb);
    free(b.rgb);
    return match ? 0 : 1;
}
