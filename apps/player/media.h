// What decode.c and sound.c share. Blood decides which clip, frame and sample is due (player.blood);
// the C here turns files into pictures and samples, and hands both to the GPU and the speaker.
#pragma once
#include "../platform_compat.h"
#include <stdbool.h>
#include <stdint.h>

#define SOUND_RATE 48000

#ifndef PATH_MAX
#define PATH_MAX 4096
#endif

static inline uint64_t mono_ns(void) {
    return zonda_mono_ns();
}

// The ring of samples between the sound decoder and the speaker. Its writer is one thread.
void ring_cue(uint64_t cue); // what is written from now on belongs to `cue`
uint32_t ring_space(void);
void ring_write(const float *stereo, uint32_t frames); // at most ring_space(); NULL writes silence

// Fades out what plays. For the UI thread, as player_sound_play() is. Nothing plays until the next player_sound_play().
void ring_stop(void);
