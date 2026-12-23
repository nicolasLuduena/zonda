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

#define RING 65536u // samples, a power of two: 1.4 s
#define FADE 240u   // samples to fade over at play and pause, so neither clicks. A cut has no fade

static struct {
    struct pw_thread_loop *loop;
    struct pw_stream *stream;
    bool mute;
    float ring[RING * 2];
    _Atomic uint64_t written, read; // sample numbers on the timeline

    // The gate says whether to play and, on the monotonic clock, from when. Its number changes every
    // time, so a clock reading is only trusted under the gate it was made for. Published under gate_seq.
    _Atomic uint64_t gate_seq, gate, open_ns;
    _Atomic bool playing;

    // The clock, published by the callback under a sequence lock.
    _Atomic uint64_t seq, heard_gate, heard_sample, heard_ns;
    _Atomic uint64_t underruns;

    // The callback's own.
    uint32_t gain; // 0..FADE
    uint64_t started_gate;
} S;

static void read_gate(uint64_t *gate, bool *open, uint64_t *from) {
    uint64_t q0, q1;
    do {
        q0 = atomic_load_explicit(&S.gate_seq, memory_order_acquire);
        *gate = atomic_load_explicit(&S.gate, memory_order_relaxed);
        *open = atomic_load_explicit(&S.playing, memory_order_relaxed);
        *from = atomic_load_explicit(&S.open_ns, memory_order_relaxed);
        atomic_thread_fence(memory_order_acquire);
        q1 = atomic_load_explicit(&S.gate_seq, memory_order_relaxed);
    } while (q0 != q1 || (q0 & 1));
}

static void publish(uint64_t gate, uint64_t sample, uint64_t ns) {
    uint64_t q = atomic_load_explicit(&S.seq, memory_order_relaxed);
    atomic_store_explicit(&S.seq, q + 1, memory_order_relaxed);
    atomic_thread_fence(memory_order_release);
    atomic_store_explicit(&S.heard_gate, gate, memory_order_relaxed);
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

static void on_process(void *arg) {
    (void)arg;
    uint64_t due = next_sample_ns();
    struct pw_buffer *b = pw_stream_dequeue_buffer(S.stream);
    if (!b) return;
    struct spa_data *d = &b->buffer->datas[0];
    float *out = d->data;
    if (!out) { pw_stream_queue_buffer(S.stream, b); return; }
    uint32_t n = d->maxsize / (2 * sizeof(float));
    if (b->requested && b->requested < n) n = (uint32_t)b->requested;
    memset(out, 0, (size_t)n * 2 * sizeof(float));
    const uint32_t total = n;

    uint64_t gate, from;
    bool open;
    read_gate(&gate, &open, &from);
    if (open && S.gain == 0 && from > due) { // not before the picture it belongs to
        uint64_t lead = (from - due) * SOUND_RATE / 1000000000uLL;
        if (lead >= n) open = false;
        else { out += lead * 2; n -= (uint32_t)lead; due = from; }
    }

    if (open || S.gain) {
        uint64_t r = atomic_load_explicit(&S.read, memory_order_relaxed);
        uint64_t w = atomic_load_explicit(&S.written, memory_order_acquire);
        uint32_t have = w - r < n ? (uint32_t)(w - r) : n;
        if (open && have) { publish(gate, r, due); S.started_gate = gate; }
        if (open && have < n && S.started_gate == gate) atomic_fetch_add_explicit(&S.underruns, 1, memory_order_relaxed);
        uint32_t i = 0;
        for (; i < have; i++) {
            if (open) { if (S.gain < FADE) S.gain++; }
            else if (S.gain == 0 || --S.gain == 0) break;
            const float *s = &S.ring[((r + i) & (RING - 1)) * 2];
            float g = S.mute ? 0.0f : (float)S.gain / FADE;
            out[i * 2] = s[0] * g;
            out[i * 2 + 1] = s[1] * g;
        }
        if (have < n) S.gain = 0;
        atomic_store_explicit(&S.read, r + i, memory_order_release);
    }
    d->chunk->offset = 0;
    d->chunk->stride = 2 * sizeof(float);
    d->chunk->size = total * 2 * sizeof(float);
    b->size = total;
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

void player_sound_gate(uint64_t gate, uint64_t playing, uint64_t open_ns) {
    uint64_t q = atomic_load_explicit(&S.gate_seq, memory_order_relaxed);
    atomic_store_explicit(&S.gate_seq, q + 1, memory_order_relaxed);
    atomic_thread_fence(memory_order_release);
    atomic_store_explicit(&S.gate, gate, memory_order_relaxed);
    atomic_store_explicit(&S.playing, playing != 0, memory_order_relaxed);
    atomic_store_explicit(&S.open_ns, open_ns, memory_order_relaxed);
    atomic_store_explicit(&S.gate_seq, q + 2, memory_order_release);
}

// Which sample of the timeline was or will be heard at `*ns`. 0 until something played under `gate`.
uint64_t player_sound_heard(uint64_t gate, uint64_t *sample, uint64_t *ns) {
    uint64_t q0, q1, g;
    do {
        q0 = atomic_load_explicit(&S.seq, memory_order_acquire);
        g = atomic_load_explicit(&S.heard_gate, memory_order_relaxed);
        *sample = atomic_load_explicit(&S.heard_sample, memory_order_relaxed);
        *ns = atomic_load_explicit(&S.heard_ns, memory_order_relaxed);
        atomic_thread_fence(memory_order_acquire);
        q1 = atomic_load_explicit(&S.seq, memory_order_relaxed);
    } while (q0 != q1 || (q0 & 1));
    return q0 != 0 && g == gate;
}

// 1: there are samples to play.
uint64_t player_sound_ready(void) { return atomic_load(&S.written) != atomic_load(&S.read); }

uint64_t player_sound_underruns(void) { return atomic_load_explicit(&S.underruns, memory_order_relaxed); }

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
    uint64_t r = atomic_load_explicit(&S.read, memory_order_relaxed);
    uint64_t have = atomic_load_explicit(&S.written, memory_order_acquire) - r, n = len / 2 < have ? len / 2 : have;
    for (uint64_t i = 0; i < n * 2; i++) stereo[i] = S.ring[(r * 2 + i) & (RING * 2 - 1)];
    atomic_store_explicit(&S.read, r + n, memory_order_release);
    return n;
}
