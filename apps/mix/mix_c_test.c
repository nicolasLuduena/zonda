// Standalone C23 sanitizer test suite for `mix.c` (compile with -fsanitize=address,undefined,leak).
// Exercises adversarial and boundary inputs directly on every FFI entrypoint and internal helper.
#include "mix.c"

#include <fcntl.h>
#include <math.h>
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

static void write_u16_le(FILE *f, uint16_t v) {
    uint8_t b[2] = { (uint8_t)(v & 0xffU), (uint8_t)((v >> 8) & 0xffU) };
    fwrite(b, 1, 2, f);
}

static void write_u32_le(FILE *f, uint32_t v) {
    uint8_t b[4] = {
        (uint8_t)(v & 0xffU),
        (uint8_t)((v >> 8) & 0xffU),
        (uint8_t)((v >> 16) & 0xffU),
        (uint8_t)((v >> 24) & 0xffU),
    };
    fwrite(b, 1, 4, f);
}

static int write_sine_wav(
    const char *path,
    uint32_t sample_rate,
    uint16_t channels,
    double freq_hz,
    double amp,
    double secs
) {
    size_t frames = (size_t)llround((double)sample_rate * secs);
    uint32_t data_bytes = (uint32_t)(frames * (size_t)channels * 2U);
    FILE *f = fopen(path, "wb");
    if (!f) return -1;
    fwrite("RIFF", 1, 4, f);
    write_u32_le(f, 36U + data_bytes);
    fwrite("WAVEfmt ", 1, 8, f);
    write_u32_le(f, 16U);
    write_u16_le(f, 1U);
    write_u16_le(f, channels);
    write_u32_le(f, sample_rate);
    write_u32_le(f, sample_rate * (uint32_t)channels * 2U);
    write_u16_le(f, (uint16_t)(channels * 2U));
    write_u16_le(f, 16U);
    fwrite("data", 1, 4, f);
    write_u32_le(f, data_bytes);

    const double two_pi = 6.28318530717958647692;
    for (size_t i = 0; i < frames; i++) {
        double t = (double)i / (double)sample_rate;
        double v = sin(two_pi * freq_hz * t) * amp;
        if (v > 1.0) v = 1.0;
        if (v < -1.0) v = -1.0;
        int16_t s = (int16_t)llround(v * 32767.0);
        for (uint16_t c = 0; c < channels; c++) {
            write_u16_le(f, (uint16_t)s);
        }
    }
    fclose(f);
    return 0;
}

static int test_time_math(void) {
    int64_t ticks = 0;
    CHECK(sample_to_ticks_c(48000ULL, 48000U, &ticks) == MIX_OK);
    CHECK(ticks == MIX_TICKS_PER_SECOND);
    CHECK(sample_to_ticks_c(0ULL, 48000U, &ticks) == MIX_OK);
    CHECK(ticks == 0);
    CHECK(sample_to_ticks_c(1ULL, 0U, &ticks) == MIX_ERR_TIME_ZERO_DENOM);
    CHECK(sample_to_ticks_c(UINT64_MAX, 48000U, &ticks) == MIX_ERR_TIME_OVERFLOW);

    int64_t s = 0;
    CHECK(ticks_to_sample_signed_floor_c(MIX_TICKS_PER_SECOND, 48000U, &s) == MIX_OK);
    CHECK(s == 48000);
    CHECK(ticks_to_sample_signed_floor_c(-1LL, 48000U, &s) == MIX_OK);
    CHECK(s == -1);
    CHECK(ticks_to_sample_signed_floor_c(-14700LL, 48000U, &s) == MIX_OK);
    CHECK(s == -1);
    CHECK(ticks_to_sample_signed_floor_c(-14701LL, 48000U, &s) == MIX_OK);
    CHECK(s == -2);
    CHECK(ticks_to_sample_signed_floor_c(0LL, 0U, &s) == MIX_ERR_TIME_ZERO_DENOM);

    int64_t ts = 0;
    CHECK(ticks_from_time_base(1000LL, 1LL, 1000LL, &ticks) == MIX_OK);
    CHECK(ticks == MIX_TICKS_PER_SECOND);
    CHECK(ticks_from_time_base(1LL, 1LL, 0LL, &ticks) == MIX_ERR_TIME_ZERO_DENOM);
    CHECK(ticks_from_time_base(1LL, 0LL, 1LL, &ticks) == MIX_ERR_TIME_ZERO_DENOM);
    CHECK(ticks_from_time_base(1LL, -1LL, 1LL, &ticks) == MIX_ERR_TIME_ZERO_DENOM);
    CHECK(ticks_from_time_base(1LL, 1LL, -1LL, &ticks) == MIX_ERR_TIME_ZERO_DENOM);
    CHECK(ticks_from_time_base(-1LL, 1LL, 2LL, &ticks) == MIX_OK);
    CHECK(ticks == -MIX_TICKS_PER_SECOND / 2);
    CHECK(ticks_from_time_base(INT64_MAX, 1LL, 1LL, &ticks) == MIX_ERR_TIME_OVERFLOW);
    CHECK(ticks_to_time_base(MIX_TICKS_PER_SECOND, 1LL, 1000000LL, &ts) == MIX_OK);
    CHECK(ts == 1000000LL);
    CHECK(ticks_to_time_base(-1LL, 1LL, 1000000LL, &ts) == MIX_OK);
    CHECK(ts == -1LL);
    CHECK(ticks_to_time_base(0LL, 0LL, 1LL, &ts) == MIX_ERR_TIME_ZERO_DENOM);
    return 0;
}

static int test_adversarial_inputs(const char *tmp_dir) {
    int64_t fields[MIX_PF_COUNT];
    uint8_t codec[64];
    uint64_t codec_len = 0;
    uint8_t err[512];
    int32_t err_no = 0;

    // 1. Empty / NUL / traversal paths.
    CHECK(mix_probe_audio((const uint8_t *)"", 0, fields, MIX_PF_COUNT, codec, sizeof(codec), &codec_len, err, sizeof(err), &err_no) == MIX_ERR_PATH_TRAVERSAL);
    const uint8_t with_nul[5] = { 'a', '.', 'w', '\0', 'v' };
    CHECK(mix_probe_audio(with_nul, 5, fields, MIX_PF_COUNT, codec, sizeof(codec), &codec_len, err, sizeof(err), &err_no) == MIX_ERR_PATH_TRAVERSAL);
    const char *trav = "../escape.wav";
    CHECK(mix_probe_audio((const uint8_t *)trav, strlen(trav), fields, MIX_PF_COUNT, codec, sizeof(codec), &codec_len, err, sizeof(err), &err_no) == MIX_ERR_PATH_TRAVERSAL);

    // 2. Undersized out_fields slice.
    CHECK(mix_probe_audio((const uint8_t *)"/nonexistent", 12, fields, 2, codec, sizeof(codec), &codec_len, err, sizeof(err), &err_no) == MIX_ERR_OPEN_FAILED);

    // 3. Directory path (not a regular file).
    CHECK(mix_probe_audio((const uint8_t *)tmp_dir, strlen(tmp_dir), fields, MIX_PF_COUNT, codec, sizeof(codec), &codec_len, err, sizeof(err), &err_no) == MIX_ERR_OPEN_FAILED);

    // 4. Missing file -> MIX_ERR_IO.
    char missing[512];
    snprintf(missing, sizeof(missing), "%s/does_not_exist.wav", tmp_dir);
    CHECK(mix_probe_audio((const uint8_t *)missing, strlen(missing), fields, MIX_PF_COUNT, codec, sizeof(codec), &codec_len, err, sizeof(err), &err_no) == MIX_ERR_IO);
    CHECK(err_no == ENOENT);

    // 5. Empty 0-byte file -> MIX_ERR_OPEN_FAILED.
    char empty_path[512];
    snprintf(empty_path, sizeof(empty_path), "%s/empty.wav", tmp_dir);
    FILE *ef = fopen(empty_path, "wb");
    CHECK(ef != NULL);
    fclose(ef);
    CHECK(mix_probe_audio((const uint8_t *)empty_path, strlen(empty_path), fields, MIX_PF_COUNT, codec, sizeof(codec), &codec_len, err, sizeof(err), &err_no) == MIX_ERR_OPEN_FAILED);

    // 6. Corrupt file -> MIX_ERR_OPEN_FAILED on both probe and decode.
    char corrupt_path[512];
    snprintf(corrupt_path, sizeof(corrupt_path), "%s/corrupt.wav", tmp_dir);
    FILE *cf = fopen(corrupt_path, "wb");
    CHECK(cf != NULL);
    fwrite("not-a-valid-audio-stream", 1, 24, cf);
    fclose(cf);
    CHECK(mix_probe_audio((const uint8_t *)corrupt_path, strlen(corrupt_path), fields, MIX_PF_COUNT, codec, sizeof(codec), &codec_len, err, sizeof(err), &err_no) == MIX_ERR_OPEN_FAILED);
    uint64_t h = 0, sc = 0;
    CHECK(mix_decode_window_48k_stereo((const uint8_t *)corrupt_path, strlen(corrupt_path), 0, 0, 0, &h, &sc, err, sizeof(err), &err_no) == MIX_ERR_OPEN_FAILED);
    CHECK(h == 0 && sc == 0);

    // 7. Invalid decode windows checked before I/O.
    CHECK(mix_decode_window_48k_stereo((const uint8_t *)missing, strlen(missing), 100, 1, 50, &h, &sc, err, sizeof(err), &err_no) == MIX_ERR_ENCODE_FAILED);
    CHECK(mix_decode_window_48k_stereo((const uint8_t *)missing, strlen(missing), 0, 1, MIX_MAX_AUDIO_SAMPLES + 1, &h, &sc, err, sizeof(err), &err_no) == MIX_ERR_DECODE_FAILED);

    // 8. Null / zero handle copy & free safety.
    float dummy[4] = { 1.0f, 2.0f, 3.0f, 4.0f };
    CHECK(mix_pcm_buf_copy(0, dummy, 4) == 0);
    mix_pcm_buf_free(0);
    return 0;
}

static int test_valid_wav_and_windowed_decode(const char *tmp_dir) {
    char wav_22k[512];
    snprintf(wav_22k, sizeof(wav_22k), "%s/mono_22k.wav", tmp_dir);
    CHECK(write_sine_wav(wav_22k, 22050, 1, 440.0, 0.7, 1.0) == 0);

    int64_t fields[MIX_PF_COUNT];
    uint8_t codec[64];
    uint64_t codec_len = 0;
    uint8_t err[512];
    int32_t err_no = 0;

    CHECK(mix_probe_audio((const uint8_t *)wav_22k, strlen(wav_22k), fields, MIX_PF_COUNT, codec, sizeof(codec), &codec_len, err, sizeof(err), &err_no) == MIX_OK);
    CHECK(fields[MIX_PF_SAMPLE_RATE] == 22050);
    CHECK(fields[MIX_PF_CHANNELS] == 1);
    CHECK(codec_len == 9 && memcmp(codec, "pcm_s16le", 9) == 0);

    // Full decode: resamples 22050 Hz mono -> 48000 Hz stereo f32.
    uint64_t h = 0, sc = 0;
    CHECK(mix_decode_window_48k_stereo((const uint8_t *)wav_22k, strlen(wav_22k), 0, 0, 0, &h, &sc, err, sizeof(err), &err_no) == MIX_OK);
    CHECK(h != 0 && sc > 90000 && sc <= 98000 && (sc % 2 == 0));
    float *full = (float *)malloc(sc * sizeof(float));
    CHECK(full != NULL);
    CHECK(mix_pcm_buf_copy(h, full, (size_t)sc) == sc);
    mix_pcm_buf_free(h);

    double sum_sq = 0.0;
    for (uint64_t i = 0; i < sc; i++) {
        CHECK(isfinite(full[i]) && full[i] >= -1.0f && full[i] <= 1.0f);
        sum_sq += (double)full[i] * (double)full[i];
    }
    double rms = sqrt(sum_sq / (double)sc);
    free(full);
    if (!(rms > 0.3 && rms < 0.6)) {
        fprintf(stderr, "unexpected mono->stereo rms: %f (sc=%llu)\n", rms, (unsigned long long)sc);
        return 1;
    }

    // Zero-length window succeeds and returns 0 samples.
    h = 0; sc = 999;
    CHECK(mix_decode_window_48k_stereo((const uint8_t *)wav_22k, strlen(wav_22k), 12000, 1, 12000, &h, &sc, err, sizeof(err), &err_no) == MIX_OK);
    CHECK(h != 0 && sc == 0);
    mix_pcm_buf_free(h);

    // Mid-file windowed decode [24000, 36000) -> exactly 12000 stereo frames = 24000 floats.
    h = 0; sc = 0;
    CHECK(mix_decode_window_48k_stereo((const uint8_t *)wav_22k, strlen(wav_22k), 24000, 1, 36000, &h, &sc, err, sizeof(err), &err_no) == MIX_OK);
    CHECK(h != 0 && sc == 24000);
    float *win = (float *)malloc(sc * sizeof(float));
    CHECK(win != NULL);
    CHECK(mix_pcm_buf_copy(h, win, (size_t)sc) == sc);
    // Partial copy boundary check.
    float small[8];
    CHECK(mix_pcm_buf_copy(h, small, 8) == 8);
    CHECK(memcmp(small, win, 8 * sizeof(float)) == 0);
    mix_pcm_buf_free(h);
    free(win);

    return 0;
}

static int test_fixtures(const char *fixture_dir) {
    char video_only[512];
    snprintf(video_only, sizeof(video_only), "%s/v1_bt709_quads.mp4", fixture_dir);
    int64_t fields[MIX_PF_COUNT];
    uint8_t codec[64];
    uint64_t codec_len = 0;
    uint8_t err[512];
    int32_t err_no = 0;
    CHECK(mix_probe_audio((const uint8_t *)video_only, strlen(video_only), fields, MIX_PF_COUNT, codec, sizeof(codec), &codec_len, err, sizeof(err), &err_no) == MIX_ERR_NO_AUDIO_STREAM);

    char av_path[512];
    snprintf(av_path, sizeof(av_path), "%s/p5_av_sample.mp4", fixture_dir);
    CHECK(mix_probe_audio((const uint8_t *)av_path, strlen(av_path), fields, MIX_PF_COUNT, codec, sizeof(codec), &codec_len, err, sizeof(err), &err_no) == MIX_OK);
    CHECK(fields[MIX_PF_SAMPLE_RATE] > 0 && fields[MIX_PF_CHANNELS] > 0);
    uint64_t h = 0, sc = 0;
    CHECK(mix_decode_window_48k_stereo((const uint8_t *)av_path, strlen(av_path), 0, 0, 0, &h, &sc, err, sizeof(err), &err_no) == MIX_OK);
    CHECK(h != 0 && sc > 0 && (sc % 2 == 0));
    mix_pcm_buf_free(h);

    char mp3_path[512];
    snprintf(mp3_path, sizeof(mp3_path), "%s/media_cover.mp3", fixture_dir);
    CHECK(mix_probe_audio((const uint8_t *)mp3_path, strlen(mp3_path), fields, MIX_PF_COUNT, codec, sizeof(codec), &codec_len, err, sizeof(err), &err_no) == MIX_OK);
    h = 0; sc = 0;
    CHECK(mix_decode_window_48k_stereo((const uint8_t *)mp3_path, strlen(mp3_path), 0, 1, 24000, &h, &sc, err, sizeof(err), &err_no) == MIX_OK);
    CHECK(h != 0 && sc > 0 && (sc % 2 == 0));
    mix_pcm_buf_free(h);
    return 0;
}

// Reads `path` as a stream in pieces of `piece` samples and checks that it gives what one decode of the
// whole file does.
static int check_stream(const char *path, size_t piece) {
    uint8_t err[512];
    int32_t err_no = 0;
    uint64_t h = 0, sc = 0, stream = 0;
    CHECK(mix_decode_window_48k_stereo((const uint8_t *)path, strlen(path), 0, 0, 0, &h, &sc, err, sizeof(err), &err_no) == MIX_OK);
    float *whole = (float *)malloc(((size_t)sc + 1) * sizeof(float));
    float *got = (float *)malloc(piece * sizeof(float));
    CHECK(whole && got);
    CHECK(mix_pcm_buf_copy(h, whole, (size_t)sc) == sc);
    mix_pcm_buf_free(h);
    CHECK(mix_stream_open((const uint8_t *)path, strlen(path), &stream, err, sizeof(err), &err_no) == MIX_OK);
    uint64_t at = 0, n = 0;
    do {
        CHECK(mix_stream_read(stream, got, piece, &n, err, sizeof(err)) == MIX_OK);
        CHECK(at + n <= sc && memcmp(whole + at, got, (size_t)n * sizeof(float)) == 0);
        at += n;
    } while (n == piece);
    CHECK(at == sc && at > 0);
    CHECK(mix_stream_read(stream, got, piece, &n, err, sizeof(err)) == MIX_OK && n == 0);
    mix_stream_close(stream);
    free(whole);
    free(got);
    return 0;
}

static int test_stream(const char *tmp_dir, const char *fixture_dir) {
    char wav[512], mp3[512], junk[512], video[512];
    snprintf(wav, sizeof(wav), "%s/stream_44k.wav", tmp_dir);
    snprintf(mp3, sizeof(mp3), "%s/media_cover.mp3", fixture_dir);
    snprintf(junk, sizeof(junk), "%s/stream_junk.mp3", tmp_dir);
    snprintf(video, sizeof(video), "%s/v1_bt709_quads.mp4", fixture_dir);
    CHECK(write_sine_wav(wav, 44100, 1, 440.0, 0.5, 2.5) == 0);
    const size_t pieces[] = { 2U, 1000U, 96000U, 1000000U };
    for (size_t i = 0; i < sizeof(pieces) / sizeof(pieces[0]); i++) {
        CHECK(check_stream(wav, pieces[i]) == 0);
        CHECK(check_stream(mp3, pieces[i]) == 0);
    }
    uint8_t err[512];
    int32_t err_no = 0;
    uint64_t stream = 1, n = 1;
    float two[2];
    FILE *f = fopen(junk, "wb");
    CHECK(f && fwrite("no audio", 1, 8, f) == 8 && fclose(f) == 0);
    CHECK(mix_stream_open((const uint8_t *)junk, strlen(junk), &stream, err, sizeof(err), &err_no) != MIX_OK && stream == 0);
    CHECK(mix_stream_open((const uint8_t *)video, strlen(video), &stream, err, sizeof(err), &err_no) == MIX_ERR_NO_AUDIO_STREAM && stream == 0);
    CHECK(mix_stream_open((const uint8_t *)"../x", 4, &stream, err, sizeof(err), &err_no) == MIX_ERR_PATH_TRAVERSAL);
    CHECK(mix_stream_open((const uint8_t *)tmp_dir, strlen(tmp_dir), &stream, err, sizeof(err), &err_no) == MIX_ERR_OPEN_FAILED);
    CHECK(mix_stream_read(0, two, 2, &n, err, sizeof(err)) == MIX_ERR_DECODE_FAILED && n == 0);
    mix_stream_close(0);
    return 0;
}

typedef struct {
    const char *wav;
    const char *mp3;
    int rc;
} MixThreadArg;

static void *mix_thread_worker(void *arg) {
    MixThreadArg *a = (MixThreadArg *)arg;
    int64_t fields[MIX_PF_COUNT];
    uint8_t codec[64], err[512];
    uint64_t codec_len = 0;
    int32_t err_no = 0;
    for (int i = 0; i < 4; i++) {
        if (mix_probe_audio((const uint8_t *)a->wav, strlen(a->wav), fields, MIX_PF_COUNT, codec, sizeof(codec), &codec_len, err, sizeof(err), &err_no) != MIX_OK) {
            a->rc = 1;
            return NULL;
        }
        uint64_t h = 0, sc = 0;
        if (mix_decode_window_48k_stereo((const uint8_t *)a->mp3, strlen(a->mp3), 0, 1, 12000, &h, &sc, err, sizeof(err), &err_no) != MIX_OK || h == 0 || sc == 0) {
            a->rc = 1;
            return NULL;
        }
        mix_pcm_buf_free(h);
        uint64_t stream = 0, n = 0;
        if (mix_stream_open((const uint8_t *)a->wav, strlen(a->wav), &stream, err, sizeof(err), &err_no) != MIX_OK || stream == 0) {
            a->rc = 1;
            return NULL;
        }
        float buf[1024];
        if (mix_stream_read(stream, buf, 1024, &n, err, sizeof(err)) != MIX_OK || n == 0) {
            mix_stream_close(stream);
            a->rc = 1;
            return NULL;
        }
        mix_stream_close(stream);
    }
    a->rc = 0;
    return NULL;
}

static int test_concurrent_mix(const char *tmp_dir, const char *fixture_dir) {
    char wav[512], mp3[512];
    snprintf(wav, sizeof(wav), "%s/stream_44k.wav", tmp_dir);
    snprintf(mp3, sizeof(mp3), "%s/media_cover.mp3", fixture_dir);

    MixThreadArg args[4];
    zonda_thread_t threads[4];
    for (int i = 0; i < 4; i++) {
        args[i] = (MixThreadArg){ .wav = wav, .mp3 = mp3, .rc = 1 };
        CHECK(zonda_thread_create(&threads[i], mix_thread_worker, &args[i]) == 0);
    }
    for (int i = 0; i < 4; i++) {
        zonda_thread_join(threads[i]);
        CHECK(args[i].rc == 0);
    }
    return 0;
}

int main(int argc, char **argv) {
    if (argc < 3) {
        fprintf(stderr, "usage: %s <tmp_dir> <fixtures_dir>\n", argv[0]);
        return 2;
    }
    int rc = test_time_math()
        | test_adversarial_inputs(argv[1])
        | test_valid_wav_and_windowed_decode(argv[1])
        | test_fixtures(argv[2])
        | test_stream(argv[1], argv[2])
        | test_concurrent_mix(argv[1], argv[2]);
    if (rc == 0) {
        printf("mix_c_test: PASS\n");
    }
    return rc;
}
