// A short sound by itself, such as the sample of a voice: it has nothing to do with the timeline, and a
// stream of its own. It comes as bytes, which are never a file on the disk: FFmpeg reads them from memory
// that has no name, through media_open like every other file.
#define _GNU_SOURCE
#include "source.h"

#include <pthread.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>

#include <pipewire/pipewire.h>
#include <spa/param/audio/format-utils.h>

#define LONGEST (30 * SOUND_RATE) // samples of it that are played
#define FADE 240u                 // samples to fade over when it is stopped
#define STEP_NS 10000000L
#define TAIL_NS 150000000L        // for what was handed over last to be heard
#define PATIENCE 300              // steps without the speaker taking anything

enum { NOTHING, PLAYING, ENDED_WELL, FAILED };

// One of them. The UI thread and the thread that plays it each hold it, and the last to let go frees it.
typedef struct {
    _Atomic int held;
    _Atomic uint32_t state;
    _Atomic bool stop;
    bool heard; // whether a speaker plays it, or only the time goes by
    float volume;
    int fd;
    float *sound; // stereo
    uint32_t count;
    _Atomic uint32_t at;
    uint32_t gain; // the callback's own
    _Atomic bool faded;
    struct pw_stream *stream;
} Sample;

static Sample *now; // the UI thread's

static void let_go(Sample *s) {
    if (atomic_fetch_sub(&s->held, 1) != 1) return;
    if (s->fd >= 0) close(s->fd);
    free(s->sound);
    free(s);
}

static bool is_gone(const void *who, uint64_t job) {
    (void)job;
    return atomic_load(&((const Sample *)who)->stop);
}

static bool keep(void *to, float *stereo, int64_t frames) {
    Sample *s = to;
    int64_t room = LONGEST - s->count, n = frames < room ? frames : room;
    memcpy(s->sound + (size_t)s->count * 2, stereo, (size_t)n * 2 * sizeof(float));
    s->count += (uint32_t)n;
    return s->count < LONGEST;
}

// Turns the bytes into samples. False: there is no sound in them.
static bool decode(Sample *s) {
    char path[32];
    snprintf(path, sizeof(path), "/proc/self/fd/%d", s->fd);
    s->sound = malloc((size_t)LONGEST * 2 * sizeof(float));
    AVFrame *f = av_frame_alloc();
    Decoding d = { .src = { .gone = is_gone, .who = s }, .until = LONGEST, .sink = keep, .to = s };
    if (s->sound && f && decoding_open(&d, path)) {
        Decoded r;
        while ((r = decoding_step(&d, f)) == MORE) av_frame_unref(f);
        if (r == ENDED) decoding_flush(&d);
    }
    decoding_close(&d);
    av_frame_free(&f);
    return s->count > 0;
}

static void on_process(void *arg) {
    Sample *s = arg;
    struct pw_buffer *b = pw_stream_dequeue_buffer(s->stream);
    if (!b) return;
    struct spa_data *d = &b->buffer->datas[0];
    float *out = d->data;
    if (!out) { pw_stream_queue_buffer(s->stream, b); return; }
    uint32_t n = d->maxsize / (2 * sizeof(float));
    if (b->requested && b->requested < n) n = (uint32_t)b->requested;
    uint32_t at = atomic_load_explicit(&s->at, memory_order_relaxed);
    bool stop = atomic_load_explicit(&s->stop, memory_order_relaxed);
    for (uint32_t i = 0; i < n; i++) {
        if (stop && s->gain) s->gain--;
        bool more = at < s->count && s->gain;
        float g = more ? s->volume * (float)s->gain / FADE : 0.0f;
        out[i * 2] = more ? s->sound[(size_t)at * 2] * g : 0.0f;
        out[i * 2 + 1] = more ? s->sound[(size_t)at * 2 + 1] * g : 0.0f;
        if (more) at++;
    }
    atomic_store_explicit(&s->at, at, memory_order_release);
    if (s->gain == 0) atomic_store_explicit(&s->faded, true, memory_order_release);
    d->chunk->offset = 0;
    d->chunk->stride = 2 * sizeof(float);
    d->chunk->size = n * 2 * sizeof(float);
    b->size = n;
    pw_stream_queue_buffer(s->stream, b);
}

static const struct pw_stream_events EVENTS = { PW_VERSION_STREAM_EVENTS, .process = on_process };

static void rest(long ns) { nanosleep(&(struct timespec){ .tv_nsec = ns }, NULL); }

static void play_silently(Sample *s) {
    uint64_t until = mono_ns() + (uint64_t)s->count * 1000000000uLL / SOUND_RATE;
    while (mono_ns() < until && !atomic_load(&s->stop)) rest(STEP_NS);
}

// False: no speaker takes it.
static bool play(Sample *s) {
    pw_init(NULL, NULL);
    struct pw_thread_loop *loop = pw_thread_loop_new("zonda-sample", NULL);
    if (!loop) return false;
    s->gain = FADE;
    pw_thread_loop_lock(loop);
    bool ok = pw_thread_loop_start(loop) == 0;
    if (ok) {
        struct pw_properties *p = pw_properties_new(PW_KEY_MEDIA_TYPE, "Audio", PW_KEY_MEDIA_CATEGORY, "Playback",
            PW_KEY_MEDIA_ROLE, "Music", PW_KEY_NODE_NAME, "zonda-sample", NULL);
        s->stream = pw_stream_new_simple(pw_thread_loop_get_loop(loop), "zonda-sample", p, &EVENTS, s);
        uint8_t mem[1024];
        struct spa_pod_builder pb = SPA_POD_BUILDER_INIT(mem, sizeof(mem));
        const struct spa_pod *params[1] = { spa_format_audio_raw_build(&pb, SPA_PARAM_EnumFormat,
            &SPA_AUDIO_INFO_RAW_INIT(.format = SPA_AUDIO_FORMAT_F32, .rate = SOUND_RATE, .channels = 2,
                                     .position = { SPA_AUDIO_CHANNEL_FL, SPA_AUDIO_CHANNEL_FR })) };
        ok = s->stream && pw_stream_connect(s->stream, PW_DIRECTION_OUTPUT, PW_ID_ANY,
            PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_MAP_BUFFERS | PW_STREAM_FLAG_RT_PROCESS, params, 1) == 0;
    }
    pw_thread_loop_unlock(loop);
    uint32_t last = 0;
    for (int still = 0; ok;) {
        uint32_t at = atomic_load_explicit(&s->at, memory_order_acquire);
        if (at >= s->count || atomic_load_explicit(&s->faded, memory_order_acquire)) { rest(TAIL_NS); break; }
        still = at == last ? still + 1 : 0;
        last = at;
        // Whoever stops it does not wait for a speaker that takes nothing.
        if (still > (atomic_load(&s->stop) ? 5 : PATIENCE)) ok = false;
        rest(STEP_NS);
    }
    pw_thread_loop_lock(loop);
    if (s->stream) pw_stream_destroy(s->stream);
    pw_thread_loop_unlock(loop);
    pw_thread_loop_stop(loop);
    pw_thread_loop_destroy(loop);
    return ok;
}

static void *sample_main(void *arg) {
    Sample *s = arg;
    bool ok = decode(s);
    if (ok && !atomic_load(&s->stop)) {
        if (s->heard) ok = play(s); else play_silently(s);
    }
    atomic_store(&s->state, ok ? ENDED_WELL : FAILED);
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
    Sample *s = calloc(1, sizeof(*s));
    if (!s) return 0;
    s->heard = heard != 0;
    s->volume = (float)(thousandths > 1000 ? 1000 : thousandths) / 1000.0f;
    atomic_store(&s->held, 2);
    atomic_store(&s->state, PLAYING);
    s->fd = memfd_create("zonda-sample", MFD_CLOEXEC);
    bool ok = s->fd >= 0 && len > 0;
    for (uint64_t done = 0; ok && done < len;) {
        ssize_t n = write(s->fd, bytes + done, len - done);
        if (n > 0) done += (uint64_t)n; else ok = false;
    }
    pthread_t thread;
    ok = ok && pthread_create(&thread, NULL, sample_main, s) == 0;
    if (!ok) { atomic_store(&s->held, 1); let_go(s); return 0; }
    pthread_detach(thread);
    now = s;
    return 1;
}

// 0: there is none. 1: it plays. 2: it came to its end. 3: it can't be played.
uint64_t player_sample_state(void) { return now ? atomic_load(&now->state) : NOTHING; }
