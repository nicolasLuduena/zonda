// Internal interface shared between `sample.c` (decode & lifecycle) and `sample_{linux,macos,win}.c`.
#pragma once
#include "source.h"

#include <stdatomic.h>
#include <stddef.h>

#define SAMPLE_LONGEST (30 * SOUND_RATE) // samples of it that are played
#define SAMPLE_FADE 240u                 // samples to fade over when it is stopped
#define SAMPLE_STEP_NS 10000000ULL
#define SAMPLE_TAIL_NS 150000000ULL      // for what was handed over last to be heard
#define SAMPLE_PATIENCE 300              // steps without the speaker taking anything

enum { SAMPLE_NOTHING, SAMPLE_PLAYING, SAMPLE_ENDED_WELL, SAMPLE_FAILED };

// One of them. The UI thread and the thread that plays it each hold it, and the last to let go frees it.
typedef struct {
    _Atomic int held;
    _Atomic uint32_t state;
    _Atomic bool stop;
    bool heard; // whether a speaker plays it, or only the time goes by
    float volume;
    uint8_t *bytes;
    size_t bytes_len;
    float *sound; // stereo
    uint32_t count;
    _Atomic uint32_t at;
    uint32_t gain; // the callback's own
    _Atomic bool faded;
} Sample;

// Renders `frames` stereo samples from `s` into `out`, fading out smoothly once `s->stop` is set.
void sample_render(Sample *s, float *out, uint32_t frames);

// Polls until `s` finishes playing, fades out, or stalls waiting for a speaker.
bool sample_wait_until_done(Sample *s, bool ok);

// OS backend: plays `s->sound` to the default output device. False: no speaker takes it.
bool sample_play_device(Sample *s);
