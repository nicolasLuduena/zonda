// Internal interface shared between `hover.c` (decode & lifecycle) and `hover_{linux,macos,win}.c`.
#pragma once
#include "source.h"

#include <stdatomic.h>
#include <stdbool.h>
#include <stdint.h>

#define HOVER_AUDIO_RING_FRAMES SOUND_RATE // 1 second of 48 kHz stereo f32 (~384 KB)
#define HOVER_AUDIO_FADE 240u              // ~5 ms fade-out on stop/mute
#define HOVER_AUDIO_STEP_NS 10000000uLL

typedef struct {
    _Atomic uint64_t write_pos;
    _Atomic uint64_t read_pos;
    _Atomic uint64_t played_frames;
    _Atomic bool faded;
    float *ring; // HOVER_AUDIO_RING_FRAMES * 2 floats
    uint32_t gain;
    float volume;
    bool heard;
    bool loop;
    int64_t start_sample;
    int64_t duration_samples;
    uint64_t owner_job;
    uint64_t audio_job;
    uint64_t silent_start_ns;
} HoverAudioSession;

typedef struct HoverAudioDev HoverAudioDev;

// Renders `frames` stereo samples from `a->ring` into `out`, fading out smoothly once stopped.
void hover_audio_render(HoverAudioSession *a, float *out, uint32_t frames);

// OS backend: opens and starts a 48 kHz stereo float output stream pulling via `hover_audio_render`.
// Returns NULL if no output device is available.
HoverAudioDev *hover_audio_dev_open(HoverAudioSession *a);

// OS backend: optionally waits briefly for fade-out, stops, and destroys the output stream.
void hover_audio_dev_close(HoverAudioDev *dev, HoverAudioSession *a, bool wait_fade);
