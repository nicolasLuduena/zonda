// The PipeWire side of the player: a ring of samples that the realtime callback plays from, and the
// moment each was heard, which is the clock the picture follows. The callback takes no locks and
// makes no allocations.
#define _GNU_SOURCE
#include "media.h"

#include <stdatomic.h>
#include <stdio.h>
#include <string.h>

#include <pipewire/pipewire.h>
#include <spa/param/audio/format-utils.h>

#define RING 65536u  // samples, a power of two: 1.4 s
#define FADE 240u    // samples to fade over at play, pause and seek, so none clicks. A cut has no fade
#define ENOUGH 4800u // samples to have before playing starts: 0.1 s
#define MS 1000000LL

// Playback starts from a cue: a place on the timeline whose sound the decoder writes behind whatever
// the ring still holds. Cues are numbered from 1. The player says from when a cue plays; the callback
// fades out what it played before, skips to the first sample of the cue and plays it at that moment.
// A cue and its place, which change together: published under a sequence lock by one thread.
typedef struct { _Atomic uint64_t seq, cue, at; } Mark;

// How loud the person wants it, in thousandths of full. Kept apart from `S`: it outlives the stream.
static _Atomic uint32_t loudness = 1000;

static struct {
    struct pw_thread_loop *loop;
    struct pw_stream *stream;
    bool mute;
    float ring[RING * 2];
    _Atomic uint64_t written, read; // samples since the stream opened

    // From the decoder's thread: the newest cue in the ring, and its first sample.
    Mark cued;

    // From the UI thread: the cue to play (0: none) and when its first sample is due, on the monotonic clock.
    Mark wanted;

    // The clock, published by the callback under a sequence lock: sample `heard_sample` of the cue is
    // heard at `heard_ns`.
    _Atomic uint64_t seq, heard_cue, heard_sample, heard_ns;
    // When the callback ran last, and the first moment that it has not filled for certain.
    _Atomic uint64_t ran_ns, free_ns;
    _Atomic uint64_t underruns;

    // The callback's own.
    uint32_t gain;     // 0..FADE
    float level;       // follows `loudness`, by one step of the fade per sample, so that no change clicks
    uint64_t cue, base; // the cue that `read` is in, and its first sample
    uint64_t asked;    // the cue that it was last told to play
    bool begun;        // some of `cue` was heard
    uint64_t next_ns;  // when sample `read` is due
    uint64_t expect_ns; // when the next buffer is due if nothing went wrong
    int odd;           // buffers in a row that were due at another time
} S;

static uint64_t samples_ns(uint64_t n) { return (uint64_t)((__uint128_t)n * 1000000000uLL / SOUND_RATE); }
static uint64_t ns_samples(uint64_t ns) { return (uint64_t)((__uint128_t)ns * SOUND_RATE / 1000000000uLL); }

static void mark(Mark *m, uint64_t cue, uint64_t at) {
    uint64_t q = atomic_load_explicit(&m->seq, memory_order_relaxed);
    atomic_store_explicit(&m->seq, q + 1, memory_order_relaxed);
    atomic_thread_fence(memory_order_release);
    atomic_store_explicit(&m->cue, cue, memory_order_relaxed);
    atomic_store_explicit(&m->at, at, memory_order_relaxed);
    atomic_store_explicit(&m->seq, q + 2, memory_order_release);
}

// Returns the cue, and its place in `*at`.
static uint64_t marked(const Mark *m, uint64_t *at) {
    uint64_t q0, q1, cue;
    do {
        q0 = atomic_load_explicit(&m->seq, memory_order_acquire);
        cue = atomic_load_explicit(&m->cue, memory_order_relaxed);
        *at = atomic_load_explicit(&m->at, memory_order_relaxed);
        atomic_thread_fence(memory_order_acquire);
        q1 = atomic_load_explicit(&m->seq, memory_order_relaxed);
    } while (q0 != q1 || (q0 & 1));
    return cue;
}

static void publish(uint64_t cue, uint64_t sample, uint64_t ns) {
    uint64_t q = atomic_load_explicit(&S.seq, memory_order_relaxed);
    atomic_store_explicit(&S.seq, q + 1, memory_order_relaxed);
    atomic_thread_fence(memory_order_release);
    atomic_store_explicit(&S.heard_cue, cue, memory_order_relaxed);
    atomic_store_explicit(&S.heard_sample, sample, memory_order_relaxed);
    atomic_store_explicit(&S.heard_ns, ns, memory_order_relaxed);
    atomic_store_explicit(&S.seq, q + 2, memory_order_release);
}

// When the next sample handed to the stream reaches the speaker.
static uint64_t next_sample_ns(void) {
    struct pw_time t;
    uint64_t now = mono_ns();
    if (pw_stream_get_time_n(S.stream, &t, sizeof(t)) < 0 || t.rate.denom == 0 || t.now == 0) return now;
    __int128 ns = (__int128)t.now + ((__int128)t.delay * 1000000000LL * t.rate.num) / t.rate.denom +
        ((__int128)(t.queued + t.buffered) * 1000000000LL) / SOUND_RATE;
    return ns > 0 ? (uint64_t)ns : 0;
}

// A callback that runs late reads the clock of the cycle after its own, which is a buffer or two off.
// Only a time that stays different is a gap in the sound.
static uint64_t without_hiccup(uint64_t due) {
    int64_t off = (int64_t)(due - S.expect_ns);
    if (off > -MS && off < MS) S.odd = 0;
    else if (off > -50 * MS && off < 50 * MS && S.odd < 2) { S.odd++; return S.expect_ns; }
    return due;
}

// Moves to the newest cue once nothing of the last one is wanted any more. Never back: the decoder may
// have written over what was read.
static void enter_cue(void) {
    uint64_t first, cue = marked(&S.cued, &first);
    if (cue == S.cue) return;
    S.cue = cue;
    S.base = first;
    S.begun = false;
    if (first > atomic_load_explicit(&S.read, memory_order_relaxed)) atomic_store_explicit(&S.read, first, memory_order_release);
}

// How many samples of cue `S.cue` the ring has from `r` on. Behind them may be those of a newer cue: the
// decoder names it before it writes any, so looking for it after `written` can't miss it.
static uint64_t left(uint64_t r) {
    uint64_t end = atomic_load_explicit(&S.written, memory_order_acquire), first;
    if (marked(&S.cued, &first) != S.cue && first < end) end = first;
    return end > r ? end - r : 0;
}

// Puts up to `n` samples into `out`, the gain going up or down by one step per sample. Returns how many.
static uint32_t copy(float *out, uint32_t n, bool up) {
    uint64_t r = atomic_load_explicit(&S.read, memory_order_relaxed), have = left(r);
    uint32_t i = 0;
    float loud = (float)atomic_load_explicit(&loudness, memory_order_relaxed) / 1000.0f;
    if (up && S.gain == 0) S.level = loud; // what starts from silence starts as loud as it is asked to be
    for (; i < n && i < have && (up || S.gain); i++) {
        if (!up) S.gain--;
        else if (S.gain < FADE) S.gain++;
        const float *s = &S.ring[((r + i) & (RING - 1)) * 2];
        if (S.level < loud) S.level = S.level + 1.0f / FADE < loud ? S.level + 1.0f / FADE : loud;
        else if (S.level > loud) S.level = S.level - 1.0f / FADE > loud ? S.level - 1.0f / FADE : loud;
        float g = S.mute ? 0.0f : (float)S.gain / FADE * S.level;
        out[i * 2] = s[0] * g;
        out[i * 2 + 1] = s[1] * g;
    }
    if (i == have && i < n) S.gain = 0;
    atomic_store_explicit(&S.read, r + i, memory_order_release);
    return i;
}

// Plays cue `S.cue` into `out`, whose first sample is heard at `due`. Every sample has its moment,
// counted from the start of the cue. If that has passed, because the server or the decoder was late or
// away, it is left out: the sound goes on where the picture is by now. A difference below a
// millisecond is only the speaker's clock, which the picture follows.
static void play(float *out, uint32_t n, uint64_t due) {
    int64_t off = (int64_t)(due - S.next_ns);
    if (S.begun && off > -MS && off < MS) S.next_ns = due;
    uint64_t skip = due > S.next_ns ? ns_samples(due - S.next_ns) : 0;
    if (skip) {
        uint64_t r = atomic_load_explicit(&S.read, memory_order_relaxed), have = left(r), now = skip < have ? skip : have;
        atomic_store_explicit(&S.read, r + now, memory_order_release);
        S.next_ns += samples_ns(now);
        S.gain = 0;
        if (now < skip) return;
    }
    uint64_t lead = S.next_ns > due ? ns_samples(S.next_ns - due) : 0;
    if (lead >= n) return;
    uint64_t at = due + samples_ns(lead), sample = atomic_load_explicit(&S.read, memory_order_relaxed) - S.base;
    uint32_t got = copy(out + lead * 2, n - (uint32_t)lead, true);
    if (got) { publish(S.cue, sample, at); S.begun = true; }
    if (S.begun && got < n - lead) atomic_fetch_add_explicit(&S.underruns, 1, memory_order_relaxed);
    S.next_ns = at + samples_ns(got);
}

static void on_process(void *arg) {
    (void)arg;
    uint64_t due = without_hiccup(next_sample_ns());
    struct pw_buffer *b = pw_stream_dequeue_buffer(S.stream);
    if (!b) return;
    struct spa_data *d = &b->buffer->datas[0];
    float *out = d->data;
    if (!out) { pw_stream_queue_buffer(S.stream, b); return; }
    uint32_t n = d->maxsize / (2 * sizeof(float));
    if (b->requested && b->requested < n) n = (uint32_t)b->requested;
    memset(out, 0, (size_t)n * 2 * sizeof(float));

    uint64_t from, cue = marked(&S.wanted, &from);
    uint32_t faded = S.gain && cue != S.cue ? copy(out, n, false) : 0;
    if (S.gain == 0) enter_cue();
    if (cue && cue == S.cue) {
        if (S.asked != cue) { S.asked = cue; S.next_ns = from; }
        play(out + faded * 2, n - faded, due + samples_ns(faded));
    }

    S.expect_ns = due + samples_ns(n);
    atomic_store_explicit(&S.free_ns, S.expect_ns + samples_ns(n), memory_order_relaxed); // one buffer more may be on its way
    atomic_store_explicit(&S.ran_ns, mono_ns(), memory_order_release);
    d->chunk->offset = 0;
    d->chunk->stride = 2 * sizeof(float);
    d->chunk->size = n * 2 * sizeof(float);
    b->size = n;
    pw_stream_queue_buffer(S.stream, b);
}

static const struct pw_stream_events EVENTS = { PW_VERSION_STREAM_EVENTS, .process = on_process };

void player_sound_close(void) {
    if (S.loop) {
        pw_thread_loop_lock(S.loop);
        if (S.stream) pw_stream_destroy(S.stream);
        pw_thread_loop_unlock(S.loop);
        pw_thread_loop_stop(S.loop);
        pw_thread_loop_destroy(S.loop);
    }
    memset(&S, 0, sizeof(S));
}

// Opens a stereo stream on the default output. 0: there is no sound server.
uint64_t player_sound_open(uint64_t mute) {
    pw_init(NULL, NULL);
    S.mute = mute != 0;
    S.level = (float)atomic_load_explicit(&loudness, memory_order_relaxed) / 1000.0f;
    S.loop = pw_thread_loop_new("zonda-sound", NULL);
    if (!S.loop) return 0;
    pw_thread_loop_lock(S.loop);
    bool ok = pw_thread_loop_start(S.loop) == 0;
    if (ok) {
        struct pw_properties *p = pw_properties_new(PW_KEY_MEDIA_TYPE, "Audio", PW_KEY_MEDIA_CATEGORY, "Playback",
            PW_KEY_MEDIA_ROLE, "Movie", PW_KEY_NODE_NAME, "zonda", PW_KEY_NODE_LATENCY, "512/48000", NULL);
        S.stream = pw_stream_new_simple(pw_thread_loop_get_loop(S.loop), "zonda", p, &EVENTS, NULL);
        uint8_t mem[1024];
        struct spa_pod_builder pb = SPA_POD_BUILDER_INIT(mem, sizeof(mem));
        const struct spa_pod *params[1] = { spa_format_audio_raw_build(&pb, SPA_PARAM_EnumFormat,
            &SPA_AUDIO_INFO_RAW_INIT(.format = SPA_AUDIO_FORMAT_F32, .rate = SOUND_RATE, .channels = 2,
                                     .position = { SPA_AUDIO_CHANNEL_FL, SPA_AUDIO_CHANNEL_FR })) };
        ok = S.stream && pw_stream_connect(S.stream, PW_DIRECTION_OUTPUT, PW_ID_ANY,
            PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_MAP_BUFFERS | PW_STREAM_FLAG_RT_PROCESS, params, 1) == 0;
    }
    pw_thread_loop_unlock(S.loop);
    if (!ok) { fprintf(stderr, "player: no sound output, playing silent\n"); player_sound_close(); }
    return ok;
}

// How loud to play from now on, in thousandths of full: 0 is silent. The clock goes on all the same.
void player_sound_volume(uint64_t thousandths) {
    atomic_store_explicit(&loudness, thousandths > 1000 ? 1000 : (uint32_t)thousandths, memory_order_relaxed);
}

// Plays `cue`, its first sample at `ns`.
void player_sound_play(uint64_t cue, uint64_t ns) { mark(&S.wanted, cue, ns); }

void ring_stop(void) { mark(&S.wanted, 0, 0); }

// Which sample of `cue` was or will be heard at `*ns`. 0 until some of it played.
uint64_t player_sound_heard(uint64_t cue, uint64_t *sample, uint64_t *ns) {
    uint64_t q0, q1, c;
    do {
        q0 = atomic_load_explicit(&S.seq, memory_order_acquire);
        c = atomic_load_explicit(&S.heard_cue, memory_order_relaxed);
        *sample = atomic_load_explicit(&S.heard_sample, memory_order_relaxed);
        *ns = atomic_load_explicit(&S.heard_ns, memory_order_relaxed);
        atomic_thread_fence(memory_order_acquire);
        q1 = atomic_load_explicit(&S.seq, memory_order_relaxed);
    } while (q0 != q1 || (q0 & 1));
    return q0 != 0 && c == cue;
}

// 1: enough of `cue` is decoded to start playing it.
uint64_t player_sound_ready(uint64_t cue) {
    uint64_t first;
    if (marked(&S.cued, &first) != cue) return 0;
    uint64_t r = atomic_load_explicit(&S.read, memory_order_acquire);
    return atomic_load_explicit(&S.written, memory_order_acquire) - (r > first ? r : first) >= ENOUGH;
}

// The first moment for which sound can still be handed over in time. 0: nothing takes it now.
uint64_t player_sound_free_ns(void) {
    uint64_t ran = atomic_load_explicit(&S.ran_ns, memory_order_acquire);
    return ran && mono_ns() < ran + 200 * MS ? atomic_load_explicit(&S.free_ns, memory_order_relaxed) : 0;
}

uint64_t player_sound_underruns(void) { return atomic_load_explicit(&S.underruns, memory_order_relaxed); }

void ring_cue(uint64_t cue) { mark(&S.cued, cue, atomic_load_explicit(&S.written, memory_order_relaxed)); }

uint32_t ring_space(void) {
    uint64_t used = atomic_load_explicit(&S.written, memory_order_relaxed) - atomic_load_explicit(&S.read, memory_order_acquire);
    return used >= RING ? 0 : RING - (uint32_t)used;
}

void ring_write(const float *stereo, uint32_t frames) {
    uint64_t w = atomic_load_explicit(&S.written, memory_order_relaxed);
    for (uint32_t i = 0; i < frames; i++) {
        float *s = &S.ring[((w + i) & (RING - 1)) * 2];
        s[0] = stereo ? stereo[i * 2] : 0.0f;
        s[1] = stereo ? stereo[i * 2 + 1] : 0.0f;
    }
    atomic_store_explicit(&S.written, w + frames, memory_order_release);
}

// Takes samples as they lie in the ring, for a check without a speaker. Returns how many pairs.
uint64_t player_sound_take(float *stereo, uint64_t len) {
    enter_cue();
    uint64_t r = atomic_load_explicit(&S.read, memory_order_relaxed), have = left(r), n = len / 2 < have ? len / 2 : have;
    for (uint64_t i = 0; i < n * 2; i++) stereo[i] = S.ring[(r * 2 + i) & (RING * 2 - 1)];
    atomic_store_explicit(&S.read, r + n, memory_order_release);
    return n;
}
