// A short sound by itself, such as the sample of a voice: it has nothing to do with the timeline, and a
// stream of its own. It comes as bytes, which are never a file on the disk: FFmpeg reads them directly
// from memory through media_open_mem, with the same format whitelist as every other file.
#include "sample_internal.h"

#include <stdlib.h>
#include <string.h>

static Sample *now; // the UI thread's

static void let_go(Sample *s) {
    if (atomic_fetch_sub(&s->held, 1) != 1) return;
    free(s->bytes);
    free(s->sound);
    free(s);
}

static bool is_gone(const void *who, uint64_t job) {
    (void)job;
    return atomic_load(&((const Sample *)who)->stop);
}

static bool keep(void *to, float *stereo, int64_t frames) {
    Sample *s = to;
    int64_t room = SAMPLE_LONGEST - s->count, n = frames < room ? frames : room;
    memcpy(s->sound + (size_t)s->count * 2, stereo, (size_t)n * 2 * sizeof(float));
    s->count += (uint32_t)n;
    return s->count < SAMPLE_LONGEST;
}

// Turns the bytes into samples. False: there is no sound in them.
static bool decode(Sample *s) {
    s->sound = malloc((size_t)SAMPLE_LONGEST * 2 * sizeof(float));
    AVFrame *f = av_frame_alloc();
    Decoding d = { .src = { .gone = is_gone, .who = s }, .until = SAMPLE_LONGEST, .sink = keep, .to = s };
    if (s->sound && f && decoding_open_mem(&d, s->bytes, s->bytes_len)) {
        Decoded r;
        while ((r = decoding_step(&d, f)) == MORE) av_frame_unref(f);
        if (r == ENDED) decoding_flush(&d);
    }
    decoding_close(&d);
    av_frame_free(&f);
    free(s->bytes);
    s->bytes = NULL;
    s->bytes_len = 0;
    return s->count > 0;
}

void sample_render(Sample *s, float *out, uint32_t frames) {
    uint32_t at = atomic_load_explicit(&s->at, memory_order_relaxed);
    bool stop = atomic_load_explicit(&s->stop, memory_order_relaxed);
    for (uint32_t i = 0; i < frames; i++) {
        if (stop && s->gain) s->gain--;
        bool more = at < s->count && s->gain;
        float g = more ? s->volume * (float)s->gain / SAMPLE_FADE : 0.0f;
        out[i * 2] = more ? s->sound[(size_t)at * 2] * g : 0.0f;
        out[i * 2 + 1] = more ? s->sound[(size_t)at * 2 + 1] * g : 0.0f;
        if (more) at++;
    }
    atomic_store_explicit(&s->at, at, memory_order_release);
    if (s->gain == 0) atomic_store_explicit(&s->faded, true, memory_order_release);
}

bool sample_wait_until_done(Sample *s, bool ok) {
    uint32_t last = 0;
    for (int still = 0; ok;) {
        uint32_t at = atomic_load_explicit(&s->at, memory_order_acquire);
        if (at >= s->count || atomic_load_explicit(&s->faded, memory_order_acquire)) {
            zonda_sleep_ns(SAMPLE_TAIL_NS);
            break;
        }
        still = at == last ? still + 1 : 0;
        last = at;
        // Whoever stops it does not wait for a speaker that takes nothing.
        if (still > (atomic_load(&s->stop) ? 5 : SAMPLE_PATIENCE)) ok = false;
        zonda_sleep_ns(SAMPLE_STEP_NS);
    }
    return ok;
}

static void play_silently(Sample *s) {
    uint64_t until = zonda_mono_ns() + (uint64_t)s->count * 1000000000uLL / SOUND_RATE;
    while (zonda_mono_ns() < until && !atomic_load(&s->stop)) zonda_sleep_ns(SAMPLE_STEP_NS);
}

static void *sample_main(void *arg) {
    Sample *s = arg;
    bool ok = decode(s);
    if (ok && !atomic_load(&s->stop)) {
        if (s->heard) ok = sample_play_device(s); else play_silently(s);
    }
    atomic_store(&s->state, ok ? SAMPLE_ENDED_WELL : SAMPLE_FAILED);
    let_go(s);
    return NULL;
}

// Stops what plays, which fades out by itself. Never waits.
void player_sample_stop(void) {
    if (!now) return;
    atomic_store(&now->stop, true);
    let_go(now);
    now = NULL;
}

// Plays the sound in these bytes, in the place of the last one. `heard` 0: without a speaker, for as long as
// it would take. 0: it can't begin.
uint64_t player_sample_play(const uint8_t *bytes, uint64_t len, uint64_t thousandths, uint64_t heard) {
    player_sample_stop();
    if (!bytes || len == 0 || len > (uint64_t)SIZE_MAX) return 0;
    Sample *s = calloc(1, sizeof(*s));
    if (!s) return 0;
    s->heard = heard != 0;
    s->volume = (float)(thousandths > 1000 ? 1000 : thousandths) / 1000.0f;
    atomic_store(&s->held, 2);
    atomic_store(&s->state, SAMPLE_PLAYING);
    s->bytes = malloc((size_t)len);
    bool ok = s->bytes != NULL;
    if (ok) {
        memcpy(s->bytes, bytes, (size_t)len);
        s->bytes_len = (size_t)len;
    }
    zonda_thread_t thread;
    ok = ok && zonda_thread_create(&thread, sample_main, s) == 0;
    if (!ok) { atomic_store(&s->held, 1); let_go(s); return 0; }
    zonda_thread_detach(thread);
    now = s;
    return 1;
}

// 0: there is none. 1: it plays. 2: it came to its end. 3: it can't be played.
uint64_t player_sample_state(void) { return now ? atomic_load(&now->state) : SAMPLE_NOTHING; }
