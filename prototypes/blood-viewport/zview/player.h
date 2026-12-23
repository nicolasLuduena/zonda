// What decode.c and sound.c share: the playback clock and the sound ring.
#pragma once
#include <stdbool.h>
#include <stdint.h>
#include <time.h>

#define SOUND_RATE 48000

static inline uint64_t mono_ns(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return (uint64_t)t.tv_sec * 1000000000uLL + (uint64_t)t.tv_nsec;
}

// Opens a stereo float stream on the default output. False: no sound server, play silent.
bool sound_open(bool mute);
void sound_close(void);

// The gate decides what the sound callback may play. It carries a serial number that changes on
// every pause, resume and seek, so a clock reading is only trusted under the gate it was made for.
void sound_gate(uint64_t gate, bool playing, uint64_t epoch);
// The callback stays silent until the first picture of `epoch` reaches the screen, at `at_ns`.
void sound_picture_shown(uint64_t epoch, uint64_t at_ns);

// The writer's side, one thread only. A segment starts at a timeline position; frames written
// after it follow on without gaps.
// False: every slot may still be in use, try again later.
bool sound_segment(uint64_t epoch, int64_t frame);
uint32_t sound_space(void);
void sound_write(const float *stereo, uint32_t frames); // at most sound_space(); NULL writes silence

// The timeline position being heard at `at_ns`. False until something played under `gate`.
bool sound_heard(uint64_t gate, uint64_t at_ns, int64_t *us);
uint64_t sound_underruns(void);
