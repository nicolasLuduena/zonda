// Shared lock-free sample ring, cue marks, fade/volume state, and speaker clock between the
// decoder/mixer threads and the platform audio backend (PipeWire / CoreAudio / WASAPI).
#pragma once
#include "media.h"

#include <stdatomic.h>
#include <stddef.h>

#define RING 65536u  // samples, a power of two: 1.4 s
#define FADE 240u    // samples to fade over at play, pause and seek, so none clicks. A cut has no fade
#define ENOUGH 4800u // samples to have before playing starts: 0.1 s
#define SOUND_MS 1000000LL
#define SOUND_NAME_WORDS 16u
#define SOUND_NAME_BYTES (SOUND_NAME_WORDS * 8u) // an output's name with the 0 at its end

// Playback starts from a cue: a place on the timeline whose sound the decoder writes behind whatever
// the ring still holds. Cues are numbered from 1. The player says from when a cue plays; the callback
// fades out what it played before, skips to the first sample of the cue and plays it at that moment.
// A cue and its place, which change together: published under a sequence lock by one thread.
typedef struct { _Atomic uint64_t seq, cue, at; } Mark;

typedef struct {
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
    uint32_t gain;      // 0..FADE
    float level;        // follows `loudness`, by one step of the fade per sample, so that no change clicks
    uint64_t cue, base; // the cue that `read` is in, and its first sample
    uint64_t asked;     // the cue that it was last told to play
    bool begun;         // some of `cue` was heard
    uint64_t next_ns;   // when sample `read` is due
    uint64_t expect_ns; // when the next buffer is due if nothing went wrong
    int odd;            // buffers in a row that were due at another time

    // The name of the current output for the UI thread, published under a sequence lock.
    _Atomic uint64_t name_seq, name[SOUND_NAME_WORDS];
} SoundRing;

static inline uint64_t sound_samples_ns(uint64_t n) {
    return (uint64_t)((unsigned __int128)n * 1000000000uLL / SOUND_RATE);
}

static inline uint64_t sound_ns_samples(uint64_t ns) {
    return (uint64_t)((unsigned __int128)ns * SOUND_RATE / 1000000000uLL);
}

// Called by OS backends on open/close and from the audio callback / render thread.
void sound_ring_reset(bool mute);
void sound_ring_clear(void);
void sound_ring_set_output_name(const char *name);
void sound_ring_render(float *out, uint32_t frames, uint64_t due_ns);
