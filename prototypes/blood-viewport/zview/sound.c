// The sound side of zview: a ring of samples that PipeWire's realtime callback plays from, and the
// clock the picture follows. The callback takes no locks and makes no allocations.
#define _GNU_SOURCE
#include "player.h"

#include <math.h>
#include <stdatomic.h>
#include <stdio.h>
#include <string.h>

#include <pipewire/pipewire.h>
#include <spa/param/audio/format-utils.h>

#define RING 65536u // frames, a power of two: 1.4 s
#define FADE 240u   // frames to fade over at a pause or seek, so neither clicks
#define SEGMENTS 64u

typedef struct { uint64_t start, epoch; int64_t offset; } Segment; // timeline frame = index + offset

static struct {
    struct pw_thread_loop *loop;
    struct pw_stream *stream;
    bool mute;
    float ring[RING * 2];
    _Atomic uint64_t written, read;
    Segment segments[SEGMENTS];
    _Atomic uint64_t segment_count;
    _Atomic uint64_t segment; // the one the callback is on, counted from 1; it only moves forward

    _Atomic uint64_t gate, epoch, picture_epoch, picture_ns;
    _Atomic bool playing;

    // The clock, published by the callback under a sequence lock.
    _Atomic uint64_t seq, heard_gate, heard_ns;
    _Atomic int64_t heard_frame;
    _Atomic uint64_t underruns;

    // The callback's own.
    uint32_t gain; // 0..FADE
    uint64_t started_gate;
} S;

static void publish(uint64_t gate, int64_t frame, uint64_t ns) {
    uint64_t q = atomic_load_explicit(&S.seq, memory_order_relaxed);
    atomic_store_explicit(&S.seq, q + 1, memory_order_relaxed);
    atomic_thread_fence(memory_order_release);
    atomic_store_explicit(&S.heard_gate, gate, memory_order_relaxed);
    atomic_store_explicit(&S.heard_frame, frame, memory_order_relaxed);
    atomic_store_explicit(&S.heard_ns, ns, memory_order_relaxed);
    atomic_store_explicit(&S.seq, q + 2, memory_order_release);
}

// When the next sample handed to the stream reaches the speaker.
static uint64_t next_sample_ns(void) {
    struct pw_time t;
    uint64_t now = mono_ns();
    if (pw_stream_get_time_n(S.stream, &t, sizeof(t)) < 0 || t.rate.denom == 0 || t.now == 0) return now;
    int64_t ns = t.now + t.delay * 1000000000LL * t.rate.num / t.rate.denom;
    return (uint64_t)(ns + (int64_t)((t.queued + t.buffered) * 1000000000uLL / SOUND_RATE));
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

    uint64_t gate = atomic_load_explicit(&S.gate, memory_order_acquire);
    uint64_t epoch = atomic_load_explicit(&S.epoch, memory_order_acquire);
    bool playing = atomic_load_explicit(&S.playing, memory_order_acquire);
    uint64_t count = atomic_load_explicit(&S.segment_count, memory_order_acquire);
    // A new segment waits until the old sound has faded out.
    if (S.gain == 0) atomic_store_explicit(&S.segment, count, memory_order_release);
    uint64_t on = atomic_load_explicit(&S.segment, memory_order_relaxed);
    const Segment *seg = on ? &S.segments[(on - 1) % SEGMENTS] : NULL;
    bool open = seg && playing && seg->epoch == epoch && atomic_load_explicit(&S.picture_epoch, memory_order_acquire) == epoch;
    uint64_t picture = atomic_load_explicit(&S.picture_ns, memory_order_relaxed);
    if (open && S.gain == 0 && picture > due) { // sound starts with the picture, not before it
        uint64_t lead = (picture - due) * SOUND_RATE / 1000000000uLL;
        if (lead >= n) open = false;
        else { out += lead * 2; n -= (uint32_t)lead; due = picture; }
    }

    if (seg && (open || S.gain)) {
        uint64_t r = atomic_load_explicit(&S.read, memory_order_relaxed);
        uint64_t w = atomic_load_explicit(&S.written, memory_order_acquire);
        if (r < seg->start) r = seg->start;
        uint32_t have = w > r ? (w - r < n ? (uint32_t)(w - r) : n) : 0;
        if (open && have) { publish(gate, (int64_t)r + seg->offset, due); S.started_gate = gate; }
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

bool sound_open(bool mute) {
    pw_init(NULL, NULL);
    S.mute = mute;
    S.loop = pw_thread_loop_new("zview-sound", NULL);
    if (!S.loop) return false;
    pw_thread_loop_lock(S.loop);
    bool ok = pw_thread_loop_start(S.loop) == 0;
    if (ok) {
        struct pw_properties *p = pw_properties_new(PW_KEY_MEDIA_TYPE, "Audio", PW_KEY_MEDIA_CATEGORY, "Playback",
            PW_KEY_MEDIA_ROLE, "Movie", PW_KEY_NODE_NAME, "zview", PW_KEY_NODE_LATENCY, "512/48000", NULL);
        S.stream = pw_stream_new_simple(pw_thread_loop_get_loop(S.loop), "zview", p, &EVENTS, NULL);
        uint8_t mem[1024];
        struct spa_pod_builder pb = SPA_POD_BUILDER_INIT(mem, sizeof(mem));
        const struct spa_pod *params[1] = { spa_format_audio_raw_build(&pb, SPA_PARAM_EnumFormat,
            &SPA_AUDIO_INFO_RAW_INIT(.format = SPA_AUDIO_FORMAT_F32, .rate = SOUND_RATE, .channels = 2,
                                     .position = { SPA_AUDIO_CHANNEL_FL, SPA_AUDIO_CHANNEL_FR })) };
        ok = S.stream && pw_stream_connect(S.stream, PW_DIRECTION_OUTPUT, PW_ID_ANY,
            PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_MAP_BUFFERS | PW_STREAM_FLAG_RT_PROCESS, params, 1) == 0;
    }
    pw_thread_loop_unlock(S.loop);
    if (!ok) { fprintf(stderr, "zview: no sound output, playing silent\n"); sound_close(); }
    return ok;
}

void sound_close(void) {
    if (!S.loop) return;
    pw_thread_loop_lock(S.loop);
    if (S.stream) pw_stream_destroy(S.stream);
    S.stream = NULL;
    pw_thread_loop_unlock(S.loop);
    pw_thread_loop_stop(S.loop);
    pw_thread_loop_destroy(S.loop);
    S.loop = NULL;
}

void sound_gate(uint64_t gate, bool playing, uint64_t epoch) {
    atomic_store_explicit(&S.epoch, epoch, memory_order_release);
    atomic_store_explicit(&S.playing, playing, memory_order_release);
    atomic_store_explicit(&S.gate, gate, memory_order_release);
}

void sound_picture_shown(uint64_t epoch, uint64_t at_ns) {
    if (atomic_load_explicit(&S.picture_epoch, memory_order_relaxed) == epoch) return;
    atomic_store_explicit(&S.picture_ns, at_ns, memory_order_relaxed);
    atomic_store_explicit(&S.picture_epoch, epoch, memory_order_release);
}

bool sound_segment(uint64_t epoch, int64_t frame) {
    uint64_t c = atomic_load_explicit(&S.segment_count, memory_order_relaxed);
    uint64_t w = atomic_load_explicit(&S.written, memory_order_relaxed);
    if (c >= SEGMENTS && atomic_load_explicit(&S.segment, memory_order_acquire) <= c + 1 - SEGMENTS) return false;
    S.segments[c % SEGMENTS] = (Segment){ .start = w, .epoch = epoch, .offset = frame - (int64_t)w };
    atomic_store_explicit(&S.segment_count, c + 1, memory_order_release);
    return true;
}

uint32_t sound_space(void) {
    uint64_t used = atomic_load_explicit(&S.written, memory_order_relaxed) - atomic_load_explicit(&S.read, memory_order_acquire);
    return used >= RING ? 0 : RING - (uint32_t)used;
}

void sound_write(const float *stereo, uint32_t frames) {
    uint64_t w = atomic_load_explicit(&S.written, memory_order_relaxed);
    for (uint32_t i = 0; i < frames; i++) {
        float *s = &S.ring[((w + i) & (RING - 1)) * 2];
        s[0] = stereo ? stereo[i * 2] : 0.0f;
        s[1] = stereo ? stereo[i * 2 + 1] : 0.0f;
    }
    atomic_store_explicit(&S.written, w + frames, memory_order_release);
}

bool sound_heard(uint64_t gate, uint64_t at_ns, int64_t *us) {
    uint64_t q0, q1, g, ns;
    int64_t frame;
    do {
        q0 = atomic_load_explicit(&S.seq, memory_order_acquire);
        g = atomic_load_explicit(&S.heard_gate, memory_order_relaxed);
        frame = atomic_load_explicit(&S.heard_frame, memory_order_relaxed);
        ns = atomic_load_explicit(&S.heard_ns, memory_order_relaxed);
        atomic_thread_fence(memory_order_acquire);
        q1 = atomic_load_explicit(&S.seq, memory_order_relaxed);
    } while (q0 != q1 || (q0 & 1));
    if (q0 == 0 || g != gate) return false;
    *us = frame * 1000000 / SOUND_RATE + ((int64_t)at_ns - (int64_t)ns) / 1000;
    return true;
}

uint64_t sound_underruns(void) { return atomic_load_explicit(&S.underruns, memory_order_relaxed); }
