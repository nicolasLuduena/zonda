// Standalone C23 sanitizer test suite for `apps/player` (compile with ASan+LSan+UBSan or TSan).
// Exercises decode.c, mixer.c, source.c, sound_ring.c, sample.c, hover.c (plus Linux platform
// files) with real multi-lane concurrent video decoding, audio mixing, lock-free ring rendering,
// hover previews, and short sample playback.
#include "media.h"
#include "source.h"
#include "sound_ring.h"

#include <math.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#define CHECK(cond) do { \
    if (!(cond)) { \
        fprintf(stderr, "FAIL %s:%d: %s\n", __FILE__, __LINE__, #cond); \
        return 1; \
    } \
} while (0)

// Forward declarations for FFI symbols implemented in decode.c, pack.c, mixer.c, hover.c, sample.c.
uint64_t player_lanes(void);
uint64_t player_film_lanes(void);
uint64_t player_film_round(void);
void player_lane_start(uint64_t i, const uint8_t *path, uint64_t len, int64_t from, int64_t until);
void player_film_lane_start(uint64_t i, const uint8_t *path, uint64_t len, int64_t from, int64_t until);
uint64_t player_lane_next(uint64_t i, int64_t *at);
void player_lane_wait(uint64_t i, uint64_t ns);
void player_lane_take(uint64_t i);
void player_lane_facts(uint64_t i, uint64_t *width, uint64_t *height, uint64_t *hash);
uint64_t player_film_facts(uint64_t i, uint64_t *width, uint64_t *height, uint64_t *bt601, uint64_t *full);
uint64_t player_film_copy(uint64_t i, uint8_t *y, uint64_t y_len, uint8_t *u, uint64_t u_len, uint8_t *v, uint64_t v_len);
uint64_t player_film_packed(uint64_t i, uint64_t *buffer, uint64_t *y_stride, uint64_t *uv_stride);
void player_film_gpu(uint64_t queue);
uint64_t player_film_pack_wants(void);
void player_film_pack_add(uint64_t buffer, uint64_t bytes);
void player_film_submitted(void);
void player_film_hold(uint64_t until);
void player_hash_pictures(void);
uint64_t player_lane_show(uint64_t i, uint64_t host, uint64_t slot);
uint64_t player_show_black(uint64_t host, uint64_t slot);
void player_sound_cue(uint64_t cue);
uint64_t player_sound_add(const uint8_t *path, uint64_t len, int64_t from, int64_t count);
void player_decode_close(void);
void player_sound_volume(uint64_t thousandths);
void player_sound_play(uint64_t cue, uint64_t ns);
uint64_t player_sound_heard(uint64_t cue, uint64_t *sample, uint64_t *ns);
uint64_t player_sound_ready(uint64_t cue);
uint64_t player_sound_free_ns(void);
uint64_t player_sound_underruns(void);

uint64_t player_mix_plan(int64_t duration);
void player_mix_add(const uint8_t *path, uint64_t len, int64_t start, int64_t end, int64_t src, int64_t src_end, uint64_t num, uint64_t den, float gain, uint64_t was_bad, uint64_t may_be_silent);
uint64_t player_mix_news(uint64_t *plan, uint64_t *clip, uint64_t *state);
uint64_t player_mix_owes(void);
void player_mix_cue(uint64_t cue, int64_t from);
void player_mix_close(void);

void player_hover_start(const uint8_t *path, uint64_t path_len, uint64_t kind, uint64_t max_w, uint64_t max_h, uint64_t max_fps, uint64_t heard);
void player_hover_stop(void);
void player_hover_set_muted(uint64_t muted, uint64_t thousandths);
uint64_t player_hover_poll(uint64_t *out_state, uint64_t *out_has_audio, uint64_t *out_w, uint64_t *out_h, uint64_t *out_progress_bp);
uint64_t player_hover_show(uint64_t host, uint64_t slot);
uint64_t player_hover_waveform(float *out_bars, uint64_t cap);
void player_hover_stats(uint64_t *out_active_decoders, uint64_t *out_active_audio, uint64_t *out_buffer_bytes, uint64_t *out_frames_emitted, uint64_t *out_frames_dropped_fps);
void player_hover_close(void);

void player_sample_stop(void);
uint64_t player_sample_play(const uint8_t *bytes, uint64_t len, uint64_t thousandths, uint64_t heard);
uint64_t player_sample_state(void);

// Stubs for window host upload & wgpuQueueWriteTexture so player C code can be exercised
// cleanly under ASan/LSan/UBSan/TSan without initializing a Vulkan driver.
static _Atomic uint64_t g_yuv_uploads = 0;
static _Atomic uint64_t g_rgba_uploads = 0;

uint64_t blood_ui_upload_external_yuv420(
    uint64_t host, uint64_t slot, const uint8_t *const planes[3],
    const uint32_t strides[3], uint32_t w, uint32_t h
) {
    (void)host;
    (void)slot;
    if (!planes || !strides || w == 0 || h == 0) return 0;
    if (!planes[0] || !planes[1] || !planes[2]) return 0;
    // Touch first and last byte of each plane to let ASan verify valid memory bounds.
    volatile uint8_t touch = 0;
    uint32_t cw = (w + 1u) / 2u, ch = (h + 1u) / 2u;
    touch ^= planes[0][0] ^ planes[0][(size_t)(h - 1u) * strides[0] + (w - 1u)];
    touch ^= planes[1][0] ^ planes[1][(size_t)(ch - 1u) * strides[1] + (cw - 1u)];
    touch ^= planes[2][0] ^ planes[2][(size_t)(ch - 1u) * strides[2] + (cw - 1u)];
    (void)touch;
    atomic_fetch_add_explicit(&g_yuv_uploads, 1, memory_order_relaxed);
    return 1;
}

uint64_t blood_ui_upload_external_pixels(
    uint64_t host, uint64_t slot, const uint8_t *px, uint64_t len,
    uint64_t w, uint64_t h, uint64_t row_bytes, uint64_t flags
) {
    (void)host;
    (void)slot;
    (void)flags;
    if (!px || w == 0 || h == 0 || row_bytes < w * 4u || len < row_bytes * (h - 1u) + w * 4u) return 0;
    volatile uint8_t touch = px[0] ^ px[(size_t)(row_bytes * (h - 1u) + w * 4u - 1u)];
    (void)touch;
    atomic_fetch_add_explicit(&g_rgba_uploads, 1, memory_order_relaxed);
    return 1;
}

void wgpuQueueWriteTexture(void *queue, const void *to, const void *data, size_t size, const void *layout, const void *extent) {
    (void)queue; (void)to; (void)data; (void)size; (void)layout; (void)extent;
}

// GPU buffers that a film's pictures are packed into: plain memory here, so that ASan sees every write that
// comes after a buffer is gone, and TSan every one that nobody waited for.
typedef struct { uint64_t size; uint8_t bytes[]; } FakeBuffer;
static _Atomic int g_buffers = 0;
static _Atomic uint64_t g_writes = 0;

static uint64_t fake_buffer(uint64_t bytes) {
    FakeBuffer *b = malloc(sizeof(FakeBuffer) + bytes);
    if (!b) return 0;
    b->size = bytes;
    atomic_fetch_add(&g_buffers, 1);
    return (uint64_t)(uintptr_t)b;
}

void wgpuQueueWriteBuffer(void *queue, void *buffer, uint64_t offset, const void *data, size_t size) {
    FakeBuffer *b = buffer;
    if (!queue || offset + size > b->size || size % 4 != 0) abort();
    memcpy(b->bytes + offset, data, size);
    atomic_fetch_add(&g_writes, 1);
}

void wgpuBufferRelease(void *buffer) { atomic_fetch_sub(&g_buffers, 1); free(buffer); }

static void write_u16_le(FILE *f, uint16_t v) {
    uint8_t b[2] = { (uint8_t)(v & 0xffu), (uint8_t)((v >> 8) & 0xffu) };
    fwrite(b, 1, 2, f);
}

static void write_u32_le(FILE *f, uint32_t v) {
    uint8_t b[4] = {
        (uint8_t)(v & 0xffu),
        (uint8_t)((v >> 8) & 0xffu),
        (uint8_t)((v >> 16) & 0xffu),
        (uint8_t)((v >> 24) & 0xffu),
    };
    fwrite(b, 1, 4, f);
}

static int write_sine_wav(const char *path, uint32_t sr, uint16_t ch, double hz, double secs) {
    size_t frames = (size_t)llround((double)sr * secs);
    uint32_t data_bytes = (uint32_t)(frames * (size_t)ch * 2u);
    FILE *f = fopen(path, "wb");
    if (!f) return -1;
    fwrite("RIFF", 1, 4, f);
    write_u32_le(f, 36u + data_bytes);
    fwrite("WAVEfmt ", 1, 8, f);
    write_u32_le(f, 16u);
    write_u16_le(f, 1u);
    write_u16_le(f, ch);
    write_u32_le(f, sr);
    write_u32_le(f, sr * (uint32_t)ch * 2u);
    write_u16_le(f, (uint16_t)(ch * 2u));
    write_u16_le(f, 16u);
    fwrite("data", 1, 4, f);
    write_u32_le(f, data_bytes);
    for (size_t i = 0; i < frames; i++) {
        double s = 0.4 * sin(6.28318530717958647692 * hz * (double)i / (double)sr);
        int16_t pcm = (int16_t)llround(s * 32767.0);
        for (uint16_t c = 0; c < ch; c++) write_u16_le(f, (uint16_t)pcm);
    }
    return fclose(f) == 0 ? 0 : -1;
}

static uint8_t *read_file_all(const char *path, size_t *out_len) {
    FILE *f = fopen(path, "rb");
    if (!f) return NULL;
    if (fseek(f, 0, SEEK_END) != 0) { fclose(f); return NULL; }
    long sz = ftell(f);
    if (sz <= 0) { fclose(f); return NULL; }
    rewind(f);
    uint8_t *buf = malloc((size_t)sz);
    if (!buf) { fclose(f); return NULL; }
    if (fread(buf, 1, (size_t)sz, f) != (size_t)sz) { free(buf); fclose(f); return NULL; }
    fclose(f);
    *out_len = (size_t)sz;
    return buf;
}

// Simulated real-time audio consumer thread racing against mixer/sound decoder threads.
typedef struct {
    _Atomic bool stop;
    _Atomic uint64_t callbacks;
} RingConsumerCtx;

static void *ring_consumer_thread(void *arg) {
    RingConsumerCtx *ctx = (RingConsumerCtx *)arg;
    float out[512 * 2];
    uint64_t due = zonda_mono_ns();
    while (!atomic_load_explicit(&ctx->stop, memory_order_acquire)) {
        sound_ring_render(out, 512u, due);
        due += sound_samples_ns(512u);
        atomic_fetch_add_explicit(&ctx->callbacks, 1, memory_order_relaxed);
        zonda_sleep_ns(1000000ULL); // 1ms cadence
    }
    return NULL;
}

static int test_decode_lanes(const char *fixtures_dir, const char *tmp_dir) {
    char v1[512], v2[512], rot[512], sar[512], bad[512];
    snprintf(v1, sizeof(v1), "%s/v1_bt709_quads.mp4", fixtures_dir);
    snprintf(v2, sizeof(v2), "%s/p5_av_sample.mp4", fixtures_dir);
    snprintf(rot, sizeof(rot), "%s/media_rot90.mp4", fixtures_dir);
    snprintf(sar, sizeof(sar), "%s/media_sar43_rot90.mp4", fixtures_dir);
    snprintf(bad, sizeof(bad), "%s/corrupt.mp4", tmp_dir);

    FILE *bf = fopen(bad, "wb");
    CHECK(bf && fwrite("not a video", 1, 11, bf) == 11 && fclose(bf) == 0);

    player_hash_pictures();
    CHECK(player_lanes() == 3);
    CHECK(player_film_lanes() == 32);
    CHECK(player_film_round() < player_film_round());
    CHECK(player_show_black(1, 1) > 0);

    // Start 4 lanes simultaneously (mix of standard player lanes and film lanes + corrupt).
    player_lane_start(0, (const uint8_t *)v1, strlen(v1), 0, TICKS);
    player_film_lane_start(1, (const uint8_t *)v2, strlen(v2), 0, TICKS);
    player_film_lane_start(2, (const uint8_t *)rot, strlen(rot), 0, TICKS);
    player_film_lane_start(3, (const uint8_t *)sar, strlen(sar), 0, TICKS);
    player_lane_start(4, (const uint8_t *)bad, strlen(bad), 0, TICKS);

    for (uint64_t lane = 0; lane < 4; lane++) {
        player_lane_wait(lane, 10000000000ULL);
        int64_t at = -1;
        uint64_t st = player_lane_next(lane, &at);
        if (st != 1) {
            fprintf(stderr, "lane %llu expected state 1, got %llu\n", (unsigned long long)lane, (unsigned long long)st);
            return 1;
        }
        player_lane_take(lane);
        uint64_t w = 0, h = 0, hash = 0;
        player_lane_facts(lane, &w, &h, &hash);
        CHECK(w > 0 && h > 0 && hash != 0);
        CHECK(player_lane_show(lane, 1, 1) > 0);
        if (lane >= 1) {
            uint64_t fw = 0, fh = 0, bt601 = 0, full = 0;
            CHECK(player_film_facts(lane, &fw, &fh, &bt601, &full) == 1);
            CHECK(fw == w && fh == h);
            size_t cw = (size_t)((fw + 1) / 2), ch = (size_t)((fh + 1) / 2);
            uint8_t *y = malloc((size_t)(fw * fh));
            uint8_t *u = malloc(cw * ch);
            uint8_t *v = malloc(cw * ch);
            CHECK(y && u && v);
            CHECK(player_film_copy(lane, y, fw * fh, u, cw * ch, v, cw * ch) == 1);
            free(y); free(u); free(v);
        }
    }

    // Corrupt lane finishes cleanly as exhausted (state 2).
    player_lane_wait(4, 2000000000ULL);
    CHECK(player_lane_next(4, NULL) == 2);

    // Rapid cancellation / seek storm on lanes 0..3 to stress thread handoff under TSan.
    for (int iter = 0; iter < 15; iter++) {
        int64_t from = (int64_t)(iter % 5) * (TICKS / 10);
        player_lane_start(0, (const uint8_t *)v1, strlen(v1), from, from + TICKS / 2);
        player_film_lane_start(1, (const uint8_t *)v2, strlen(v2), from, from + TICKS / 2);
        if (iter % 3 == 0) {
            player_lane_wait(0, 50000000ULL);
            int64_t at = 0;
            if (player_lane_next(0, &at) == 1) {
                player_lane_take(0);
                (void)player_lane_show(0, 1, 1);
            }
        }
    }
    // Empty path drops the lane cleanly.
    player_lane_start(0, NULL, 0, 0, 0);

    // Out-of-bounds lane checks.
    CHECK(player_lane_next(999, NULL) == 2);
    CHECK(player_lane_show(999, 1, 1) == 0);

    player_decode_close();
    return 0;
}

// As a film does each refresh: makes the buffers that the lanes ask for.
static int serve_buffers(void) {
    int made = 0;
    for (uint64_t bytes; (bytes = player_film_pack_wants()) > 0; made++) player_film_pack_add(fake_buffer(bytes), bytes);
    return made;
}

// Whether the packed picture taken last on `lane` is the one `player_film_copy` gives, row for row.
static bool packed_as_copied(uint64_t lane, uint64_t buffer, uint64_t ys, uint64_t uvs) {
    uint64_t w = 0, h = 0, bt601 = 0, full = 0;
    if (player_film_facts(lane, &w, &h, &bt601, &full) != 1) return false;
    size_t cw = (size_t)((w + 1) / 2), ch = (size_t)((h + 1) / 2);
    uint8_t *y = malloc(w * h), *u = malloc(cw * ch), *v = malloc(cw * ch);
    bool ok = y && u && v && player_film_copy(lane, y, w * h, u, cw * ch, v, cw * ch) == 1;
    const FakeBuffer *b = (const FakeBuffer *)(uintptr_t)buffer;
    ok = ok && ys % 256 == 0 && uvs % 256 == 0 && ys >= w && uvs >= cw && b->size >= ys * h + 2 * uvs * ch;
    const uint8_t *to = b->bytes;
    for (size_t r = 0; ok && r < h; r++) ok = memcmp(to + r * ys, y + r * w, w) == 0;
    for (size_t r = 0; ok && r < ch; r++) {
        ok = memcmp(to + h * ys + r * uvs, u + r * cw, cw) == 0 &&
             memcmp(to + h * ys + ch * uvs + r * uvs, v + r * cw, cw) == 0;
    }
    free(y); free(u); free(v);
    return ok;
}

// Pictures of a film are packed for the GPU on their lane's thread. Whoever takes one that isn't yet gets
// told so, and nothing is written to a buffer that the GPU still reads or that is gone.
static int test_packed_pictures(const char *fixtures_dir) {
    char v2[512], rot[512];
    snprintf(v2, sizeof(v2), "%s/p5_av_sample.mp4", fixtures_dir);
    snprintf(rot, sizeof(rot), "%s/media_rot90.mp4", fixtures_dir);
    uint64_t buffer = 0, ys = 0, uvs = 0;

    // Without a GPU nothing is packed and nothing asked for.
    player_film_lane_start(1, (const uint8_t *)v2, strlen(v2), 0, TICKS);
    player_lane_wait(1, 10000000000ULL);
    CHECK(player_lane_next(1, NULL) == 1);
    CHECK(player_film_pack_wants() == 0);
    player_lane_take(1);
    CHECK(player_film_packed(1, &buffer, &ys, &uvs) == 0);

    // While the UI thread has the GPU, pictures are decoded but not packed. After that they are, unasked.
    player_film_gpu(1);
    uint64_t writes = atomic_load(&g_writes), until = zonda_mono_ns() + 300000000ULL;
    player_film_hold(until);
    player_film_lane_start(1, (const uint8_t *)v2, strlen(v2), 0, TICKS);
    player_lane_wait(1, 10000000000ULL);
    CHECK(player_lane_next(1, NULL) == 1);
    serve_buffers();
    usleep(20000);
    uint64_t early = atomic_load(&g_writes);
    if (zonda_mono_ns() < until) CHECK(early == writes);
    for (int i = 0; i < 1000 && atomic_load(&g_writes) == writes; i++) { serve_buffers(); usleep(5000); }
    CHECK(zonda_mono_ns() >= until);
    CHECK(atomic_load(&g_writes) > writes);

    int packed = 0;
    for (int round = 0; round < 3; round++) {
        player_film_gpu(1);
        player_film_lane_start(1, (const uint8_t *)v2, strlen(v2), 0, TICKS);
        player_film_lane_start(2, (const uint8_t *)rot, strlen(rot), 0, TICKS);
        for (int refresh = 0; refresh < 60; refresh++) {
            serve_buffers();
            usleep(2000);
            for (uint64_t lane = 1; lane <= 2; lane++) {
                if (player_lane_next(lane, NULL) != 1) continue;
                player_lane_take(lane);
                if (player_film_packed(lane, &buffer, &ys, &uvs) != 1) continue;
                CHECK(packed_as_copied(lane, buffer, ys, uvs));
                packed++;
                // The GPU still has to read it: whatever the lane does now must leave it alone.
                if (refresh % 7 == 3) player_film_lane_start(lane, (const uint8_t *)v2, strlen(v2), 0, TICKS);
            }
            if (refresh % 2) player_film_submitted();
        }
        CHECK(atomic_load(&g_buffers) > 0 && atomic_load(&g_buffers) <= 16);
        // The GPU goes while the lanes are at work: no buffer outlives it, and none is written to.
        player_film_lane_start(1, (const uint8_t *)v2, strlen(v2), 0, TICKS);
        player_film_gpu(0);
        CHECK(atomic_load(&g_buffers) == 0);
        CHECK(player_film_packed(1, &buffer, &ys, &uvs) == 0);
    }
    CHECK(packed > 30);
    player_decode_close();
    player_film_gpu(0);
    CHECK(atomic_load(&g_buffers) == 0);
    return 0;
}

// Generates a minimal valid H.264 MP4 of dimensions `(w, h)` (e.g., 8448x64 > 8,192 px)
// directly via FFmpeg C API so >8,192 px handling is tested hermetically without external tools.
static bool make_wide_video_mp4(const char *path, int w, int h) {
    const AVCodec *enc = avcodec_find_encoder_by_name("libx264");
    if (!enc) enc = avcodec_find_encoder(AV_CODEC_ID_H264);
    if (!enc) return false;
    AVFormatContext *oc = NULL;
    if (avformat_alloc_output_context2(&oc, NULL, "mp4", path) < 0 || !oc) return false;
    AVStream *st = avformat_new_stream(oc, enc);
    AVCodecContext *cc = st ? avcodec_alloc_context3(enc) : NULL;
    if (!st || !cc) { avcodec_free_context(&cc); avformat_free_context(oc); return false; }
    cc->width = w; cc->height = h; cc->pix_fmt = AV_PIX_FMT_YUV420P;
    cc->time_base = (AVRational){ 1, 10 }; cc->framerate = (AVRational){ 10, 1 };
    if (oc->oformat->flags & AVFMT_GLOBALHEADER) cc->flags |= AV_CODEC_FLAG_GLOBAL_HEADER;
    AVDictionary *opts = NULL;
    av_dict_set(&opts, "preset", "ultrafast", 0);
    int r = avcodec_open2(cc, enc, &opts);
    av_dict_free(&opts);
    if (r >= 0) r = avcodec_parameters_from_context(st->codecpar, cc);
    if (r >= 0) r = avio_open(&oc->pb, path, AVIO_FLAG_WRITE);
    if (r >= 0) r = avformat_write_header(oc, NULL);
    AVFrame *f = av_frame_alloc();
    AVPacket *pkt = av_packet_alloc();
    if (r >= 0 && f && pkt) {
        f->format = AV_PIX_FMT_YUV420P; f->width = w; f->height = h;
        r = av_frame_get_buffer(f, 32);
        for (int i = 0; r >= 0 && i < 3; i++) {
            av_frame_make_writable(f);
            memset(f->data[0], (uint8_t)(40 + i * 40), (size_t)f->linesize[0] * (size_t)h);
            memset(f->data[1], 128, (size_t)f->linesize[1] * (size_t)(h / 2));
            memset(f->data[2], 128, (size_t)f->linesize[2] * (size_t)(h / 2));
            f->pts = i;
            r = avcodec_send_frame(cc, f);
            while (r >= 0 && avcodec_receive_packet(cc, pkt) == 0) {
                av_packet_rescale_ts(pkt, cc->time_base, st->time_base);
                pkt->stream_index = st->index;
                av_interleaved_write_frame(oc, pkt);
                av_packet_unref(pkt);
            }
        }
        if (r >= 0 && avcodec_send_frame(cc, NULL) >= 0) {
            while (avcodec_receive_packet(cc, pkt) == 0) {
                av_packet_rescale_ts(pkt, cc->time_base, st->time_base);
                pkt->stream_index = st->index;
                av_interleaved_write_frame(oc, pkt);
                av_packet_unref(pkt);
            }
        }
        if (r >= 0) av_write_trailer(oc);
    }
    av_packet_free(&pkt);
    av_frame_free(&f);
    avcodec_free_context(&cc);
    if (oc->pb) avio_closep(&oc->pb);
    avformat_free_context(oc);
    return r >= 0;
}

// Encodes a tiny valid single-frame PNG of dimensions `(w, h)` via FFmpeg so extreme aspect
// ratios (e.g. `16384x2`) can be tested without codec macroblock height minimums.
static bool make_solid_png(const char *path, int w, int h) {
    const AVCodec *enc = avcodec_find_encoder(AV_CODEC_ID_PNG);
    if (!enc) return false;
    AVCodecContext *cc = avcodec_alloc_context3(enc);
    AVFrame *f = av_frame_alloc();
    AVPacket *pkt = av_packet_alloc();
    bool ok = false;
    if (cc && f && pkt) {
        cc->width = w; cc->height = h; cc->pix_fmt = AV_PIX_FMT_RGB24;
        cc->time_base = (AVRational){ 1, 1 };
        if (avcodec_open2(cc, enc, NULL) >= 0) {
            f->format = AV_PIX_FMT_RGB24; f->width = w; f->height = h;
            if (av_frame_get_buffer(f, 32) >= 0) {
                memset(f->data[0], 96, (size_t)f->linesize[0] * (size_t)h);
                f->pts = 0;
                if (avcodec_send_frame(cc, f) >= 0 && avcodec_receive_packet(cc, pkt) == 0) {
                    FILE *fp = fopen(path, "wb");
                    if (fp && fwrite(pkt->data, 1, (size_t)pkt->size, fp) == (size_t)pkt->size && fclose(fp) == 0) {
                        ok = true;
                    } else if (fp) {
                        fclose(fp);
                    }
                }
            }
        }
    }
    av_packet_free(&pkt);
    av_frame_free(&f);
    avcodec_free_context(&cc);
    return ok;
}

// Writes a minimal PNG header claiming `(w, h)` (e.g. `16384x12288` = 201 MP > MAX_CODED_PIXELS)
// so area-cap rejection is tested without allocating hundreds of megabytes.
static bool write_png_header_bomb(const char *path, uint32_t w, uint32_t h) {
    uint8_t buf[33] = {
        0x89, 'P', 'N', 'G', 0x0d, 0x0a, 0x1a, 0x0a,
        0x00, 0x00, 0x00, 0x0d, 'I', 'H', 'D', 'R',
        (uint8_t)(w >> 24), (uint8_t)(w >> 16), (uint8_t)(w >> 8), (uint8_t)w,
        (uint8_t)(h >> 24), (uint8_t)(h >> 16), (uint8_t)(h >> 8), (uint8_t)h,
        8, 2, 0, 0, 0,
        0, 0, 0, 0,
    };
    FILE *fp = fopen(path, "wb");
    if (!fp) return false;
    bool ok = fwrite(buf, 1, sizeof(buf), fp) == sizeof(buf);
    return fclose(fp) == 0 && ok;
}

static bool never_gone(const void *who, uint64_t job) { (void)who; (void)job; return false; }

static int test_over_8192px_video(const char *tmp_dir) {
    char wide[512], extreme[512], bomb[512];
    snprintf(wide, sizeof(wide), "%s/wide_8448x64.mp4", tmp_dir);
    snprintf(extreme, sizeof(extreme), "%s/extreme_16384x2.png", tmp_dir);
    snprintf(bomb, sizeof(bomb), "%s/bomb_16384x12288.png", tmp_dir);

    CHECK(make_wide_video_mp4(wide, 8448, 64));

    // 1. Both standard lane (`to_yuv420`) and film lane (`to_displayed`) must downscale >8,192 px
    //    video cleanly to even dimensions <= 8,192 px without crashing or failing GPU upload.
    player_lane_start(0, (const uint8_t *)wide, strlen(wide), 0, TICKS);
    player_film_lane_start(1, (const uint8_t *)wide, strlen(wide), 0, TICKS);
    for (uint64_t lane = 0; lane < 2; lane++) {
        player_lane_wait(lane, 10000000000ULL);
        int64_t at = -1;
        CHECK(player_lane_next(lane, &at) == 1);
        player_lane_take(lane);
        uint64_t w = 0, h = 0, hash = 0;
        player_lane_facts(lane, &w, &h, &hash);
        CHECK(w >= 2 && w <= MAX_DIM && (w & 1u) == 0);
        CHECK(h >= 2 && h <= MAX_DIM && (h & 1u) == 0);
        CHECK(player_lane_show(lane, 1, 1) > 0);
    }

    // 2. Extreme aspect ratios `16384x2` and `16384x6` must clamp proportionally to even >= 2
    //    on BOTH standard lane (`to_yuv420`) and film lane (`look_at` / `to_displayed`), never odd `8192x1`/`8192x3`.
    char extreme6[512];
    snprintf(extreme6, sizeof(extreme6), "%s/extreme_16384x6.png", tmp_dir);
    CHECK(make_solid_png(extreme, 16384, 2));
    CHECK(make_solid_png(extreme6, 16384, 6));
    player_lane_start(0, (const uint8_t *)extreme, strlen(extreme), 0, TICKS);
    player_film_lane_start(1, (const uint8_t *)extreme, strlen(extreme), 0, TICKS);
    player_film_lane_start(2, (const uint8_t *)extreme6, strlen(extreme6), 0, TICKS);
    for (uint64_t lane = 0; lane < 3; lane++) {
        player_lane_wait(lane, 10000000000ULL);
        int64_t ex_at = -1;
        CHECK(player_lane_next(lane, &ex_at) == 1);
        player_lane_take(lane);
        uint64_t ex_w = 0, ex_h = 0, ex_hash = 0;
        player_lane_facts(lane, &ex_w, &ex_h, &ex_hash);
        CHECK(ex_w == MAX_DIM && ex_h >= 2 && (ex_h & 1u) == 0);
        CHECK(player_lane_show(lane, 1, 1) > 0);
    }
    player_decode_close();

    // 3. Hostile pixel-area bomb `16384x12288` (201 MP > MAX_CODED_PIXELS) must be rejected cleanly.
    CHECK(write_png_header_bomb(bomb, 16384u, 12288u));
    Source bomb_src = { .gone = never_gone };
    CHECK(!source_open(&bomb_src, bomb, AVMEDIA_TYPE_VIDEO, 1));
    source_close(&bomb_src);

    // 4. Hover preview also decodes & downscales >8,192 px video within its pixel budget (must reach Ready, never silently time out).
    player_hover_start((const uint8_t *)wide, strlen(wide), 2, 320, 180, 24, 0);
    bool got_ready = false;
    for (int i = 0; i < 200; i++) {
        uint64_t st = 0, ha = 0, w = 0, h = 0, prog = 0;
        (void)player_hover_poll(&st, &ha, &w, &h, &prog);
        if (st == 2) {
            CHECK(w > 0 && w <= 320 && h > 0 && h <= 180);
            CHECK(player_hover_show(1, 2) > 0);
            got_ready = true;
            break;
        }
        CHECK(st != 3); // must not fail on valid 8448x64 video
        zonda_sleep_ns(10000000ULL);
    }
    CHECK(got_ready);
    player_hover_close();
    return 0;
}

static int test_sound_and_mixer_threads(const char *fixtures_dir, const char *tmp_dir) {
    char wav1[512], wav2[512], av[512], missing[512];
    snprintf(wav1, sizeof(wav1), "%s/tone_a.wav", tmp_dir);
    snprintf(wav2, sizeof(wav2), "%s/tone_b.wav", tmp_dir);
    snprintf(av, sizeof(av), "%s/p5_av_sample.mp4", fixtures_dir);
    snprintf(missing, sizeof(missing), "%s/does_not_exist.wav", tmp_dir);
    CHECK(write_sine_wav(wav1, 48000, 2, 440.0, 0.5) == 0);
    CHECK(write_sine_wav(wav2, 44100, 1, 880.0, 0.5) == 0);

    sound_ring_reset(false);
    player_sound_volume(800);

    RingConsumerCtx rctx = { .stop = false, .callbacks = 0 };
    zonda_thread_t consumer;
    CHECK(zonda_thread_create(&consumer, ring_consumer_thread, &rctx) == 0);

    // 1. Exercise decode.c's sound thread + ring_consumer concurrently.
    for (uint64_t cue = 1; cue <= 4; cue++) {
        player_sound_cue(cue);
        CHECK(player_sound_add((const uint8_t *)wav1, strlen(wav1), 0, 12000) == 1);
        CHECK(player_sound_add((const uint8_t *)av, strlen(av), 0, 12000) == 1);
        CHECK(player_sound_add(NULL, 0, 0, 2400) == 1);
        player_sound_play(cue, zonda_mono_ns());
        zonda_sleep_ns(25000000ULL);
        uint64_t sample = 0, ns = 0;
        (void)player_sound_heard(cue, &sample, &ns);
        (void)player_sound_ready(cue);
        (void)player_sound_free_ns();
        (void)player_sound_underruns();
    }
    player_decode_close();

    // 2. Exercise mixer.c's multi-clip mixing thread + news queue + ring_consumer concurrently.
    for (uint64_t cue = 10; cue <= 14; cue++) {
        uint64_t plan_id = player_mix_plan(TICKS);
        CHECK(plan_id > 0);
        player_mix_add((const uint8_t *)wav1, strlen(wav1), 0, 24000, 0, 24000, 1, 1, 0.7f, 0, 0);
        player_mix_add((const uint8_t *)wav2, strlen(wav2), 4000, 24000, 0, 20000, 1, 1, 0.5f, 0, 0);
        player_mix_add((const uint8_t *)missing, strlen(missing), 0, 12000, 0, 12000, 1, 1, 0.5f, 0, 0);
        // Adversarial inputs: negative src, inverted range, zero/oversized rates, non-finite gain,
        // INT64_MAX src_end, and extreme playback_rate (must be rejected or saturate without UB/OOB).
        player_mix_add((const uint8_t *)wav1, strlen(wav1), 0, 24000, -100, 24000, 1, 1, 0.5f, 0, 0);
        player_mix_add((const uint8_t *)wav1, strlen(wav1), 0, 24000, 1000, 500, 1, 1, 0.5f, 0, 0);
        player_mix_add((const uint8_t *)wav1, strlen(wav1), 0, 24000, 0, 24000, 0, 1, 0.5f, 0, 0);
        player_mix_add((const uint8_t *)wav1, strlen(wav1), 0, 24000, 0, 24000, (uint64_t)INT64_MAX + 1ULL, 1, 0.5f, 0, 0);
        player_mix_add((const uint8_t *)wav1, strlen(wav1), 0, 24000, 0, 24000, 1, 1, NAN, 0, 0);
        player_mix_add((const uint8_t *)wav1, strlen(wav1), 0, 24000, 0, INT64_MAX, 3, 2, 0.25f, 0, 0);
        player_mix_add((const uint8_t *)wav1, strlen(wav1), 0, 24000, INT64_MAX - 10, INT64_MAX, (uint64_t)INT64_MAX, 1, 0.25f, 0, 0);
        player_mix_cue(cue, 0);
        player_sound_play(cue, zonda_mono_ns());
        zonda_sleep_ns(30000000ULL);
        uint64_t np = 0, nc = 0, ns = 0;
        while (player_mix_news(&np, &nc, &ns)) {
            CHECK(np <= plan_id);
        }
        (void)player_mix_owes();
    }
    player_mix_close();

    atomic_store_explicit(&rctx.stop, true, memory_order_release);
    zonda_thread_join(consumer);
    CHECK(atomic_load_explicit(&rctx.callbacks, memory_order_relaxed) > 0);
    sound_ring_clear();
    return 0;
}

static int test_hover_and_sample_threads(const char *fixtures_dir, const char *tmp_dir) {
    char vid[512], img[512], aud[512], wav[512];
    snprintf(vid, sizeof(vid), "%s/p5_av_sample.mp4", fixtures_dir);
    snprintf(img, sizeof(img), "%s/a2_sample_quad.png", fixtures_dir);
    snprintf(aud, sizeof(aud), "%s/media_cover.mp3", fixtures_dir);
    snprintf(wav, sizeof(wav), "%s/sample_tone.wav", tmp_dir);
    CHECK(write_sine_wav(wav, 48000, 2, 523.25, 0.15) == 0);

    // 1. Hover image, video, audio, muted/unmuted (heard=0 so no PipeWire server needed), rapid switch.
    player_hover_start((const uint8_t *)img, strlen(img), 1, 320, 180, 30, 0);
    for (int i = 0; i < 100; i++) {
        uint64_t st = 0, ha = 0, w = 0, h = 0, prog = 0;
        if (player_hover_poll(&st, &ha, &w, &h, &prog) && st == 2) {
            CHECK(player_hover_show(1, 2) > 0);
            break;
        }
        zonda_sleep_ns(5000000ULL);
    }

    player_hover_start((const uint8_t *)vid, strlen(vid), 2, 320, 180, 30, 0);
    for (int i = 0; i < 100; i++) {
        uint64_t st = 0, ha = 0, w = 0, h = 0, prog = 0;
        if (player_hover_poll(&st, &ha, &w, &h, &prog)) {
            (void)player_hover_show(1, 2);
            if (i == 5) player_hover_set_muted(0, 500);
            if (i == 10) break;
        }
        zonda_sleep_ns(5000000ULL);
    }

    player_hover_start((const uint8_t *)aud, strlen(aud), 3, 320, 180, 30, 0);
    player_hover_set_muted(0, 700);
    for (int i = 0; i < 100; i++) {
        float bars[64];
        if (player_hover_waveform(bars, 64) > 0) break;
        zonda_sleep_ns(5000000ULL);
    }
    player_hover_set_muted(1, 0);

    // Rapid hover switching + invalid paths.
    for (int i = 0; i < 10; i++) {
        const char *p = (i % 3 == 0) ? vid : (i % 3 == 1) ? img : aud;
        uint64_t k = (i % 3 == 0) ? 2 : (i % 3 == 1) ? 1 : 3;
        player_hover_start((const uint8_t *)p, strlen(p), k, 240, 135, 24, 0);
        zonda_sleep_ns(3000000ULL);
    }
    player_hover_start((const uint8_t *)"", 0, 2, 240, 135, 24, 0);
    player_hover_stop();
    uint64_t ad = 0, aa = 0, bb = 0, fe = 0, fd = 0;
    player_hover_stats(&ad, &aa, &bb, &fe, &fd);
    player_hover_close();

    // 2. Sample playback (heard=0 silent clock path + rapid replacement + corrupt bytes).
    size_t wav_len = 0;
    uint8_t *wav_bytes = read_file_all(wav, &wav_len);
    CHECK(wav_bytes != NULL && wav_len > 44);
    CHECK(player_sample_play(wav_bytes, wav_len, 800, 0) == 1);
    zonda_sleep_ns(15000000ULL);
    // Replace mid-playback.
    CHECK(player_sample_play(wav_bytes, wav_len, 500, 0) == 1);
    for (int i = 0; i < 100 && player_sample_state() == 1; i++) zonda_sleep_ns(5000000ULL);
    CHECK(player_sample_state() == 2);
    // Corrupt bytes fail cleanly.
    const uint8_t junk[16] = "not-audio-bytes";
    CHECK(player_sample_play(junk, sizeof(junk), 500, 0) == 1);
    for (int i = 0; i < 100 && player_sample_state() == 1; i++) zonda_sleep_ns(5000000ULL);
    CHECK(player_sample_state() == 3);
    player_sample_stop();
    // Wait briefly for any detached sample thread to drop its ref so LSan sees zero leaks.
    zonda_sleep_ns(30000000ULL);
    free(wav_bytes);
    return 0;
}

int main(int argc, char **argv) {
    if (argc < 3) {
        fprintf(stderr, "usage: %s <tmp_dir> <fixtures_dir>\n", argv[0]);
        return 2;
    }
    int rc = 0;
    rc |= test_decode_lanes(argv[2], argv[1]);
    rc |= test_packed_pictures(argv[2]);
    rc |= test_over_8192px_video(argv[1]);
    rc |= test_sound_and_mixer_threads(argv[2], argv[1]);
    rc |= test_hover_and_sample_threads(argv[2], argv[1]);
    if (rc == 0) {
        printf("player_c_test: PASS (yuv_uploads=%llu rgba_uploads=%llu)\n",
               (unsigned long long)atomic_load(&g_yuv_uploads),
               (unsigned long long)atomic_load(&g_rgba_uploads));
    }
    return rc;
}
