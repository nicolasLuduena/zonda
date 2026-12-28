// Pictures of a film packed into buffers on the GPU, ahead of the frame that shows them. The threads of the
// lanes write them (decode.c); the buffers themselves are made and let go on the UI thread (film_textures.blood).
#pragma once
#include "source.h"

// A thread's memory to lay a picture out in.
typedef struct { uint8_t *bytes; uint64_t size; } Room;

// A picture on its way into a buffer. `use` is the number of that use of the buffer, never 0 and never given twice.
typedef struct { uint64_t use, bytes; void *queue, *buffer; } PackJob;

typedef enum {
    PACK_GO,    // write it, then `pack_end`
    PACK_NONE,  // there is no GPU, or no buffer: `lanes_wake_starved` tells when that changed
    PACK_LATER, // the UI thread has the GPU until `*until`
} PackAnswer;

PackAnswer pack_begin(const AVFrame *f, PackJob *job, uint64_t *until);
bool pack_write(const PackJob *job, const AVFrame *f, Room *room);
void pack_end(const PackJob *job, bool keep);

bool pack_holds(uint64_t use);      // the buffer has the picture of that use, or is about to
void pack_let_go(uint64_t use);     // unless it was taken: then it is the GPU's until `player_film_submitted`
bool pack_ready(uint64_t use);      // it is written, and nobody took it
// For a copy in the next frame. False: it isn't written yet, or no more.
bool pack_take(uint64_t use, const AVFrame *f, uint64_t *buffer, uint64_t *y_stride, uint64_t *uv_stride);

void lanes_wake_starved(void);      // decode.c
