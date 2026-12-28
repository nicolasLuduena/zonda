// The buffers that pictures are packed into. A lane writes one with `wgpuQueueWriteBuffer`, which copies before
// it takes a lock that matters to the UI thread. A buffer goes FREE -> WRITING -> FULL -> TAKEN -> FREE; the last
// step only after what copies it to its texture was submitted.
#include "pack.h"

#include <stdlib.h>
#include <string.h>

#define PACKS 64
#define PACKS_BYTES (256uLL << 20)  // that they take together. Pictures beyond that are written when shown
#define ROW_ALIGN 256u              // of a row in a buffer that is copied to a texture

void wgpuQueueWriteBuffer(void *queue, void *buffer, uint64_t offset, const void *data, size_t size);
void wgpuBufferRelease(void *buffer);

typedef enum { FREE, WRITING, FULL, TAKEN } State;

typedef struct {
    void *buffer;
    uint64_t bytes;
    uint64_t use;   // raised over all buffers whenever one is claimed: who has an older number has lost it
    State state;
} Pack;

static struct {
    zonda_mutex_t mu;   // taken after a lane's, never before
    zonda_cond_t idle;
    void *queue;        // NULL: there is no GPU to write to
    Pack p[PACKS];
    int count, writing;
    uint64_t bytes, uses;
    uint64_t wants;     // the smallest picture that found no buffer: a huge one can't keep the others from theirs
    uint64_t held;      // nothing is packed before this time, see `player_film_hold`
} P = { .mu = ZONDA_MUTEX_INIT, .idle = ZONDA_COND_INIT };

static Pack *pack_of(uint64_t use) {
    for (int i = 0; use && i < P.count; i++) if (P.p[i].use == use) return &P.p[i];
    return NULL;
}

// Moves the buffer on when it is in state `from`. False: it isn't, or it is another picture's by now.
static bool step(uint64_t use, State from, State to) {
    if (!use) return false;
    zonda_mutex_lock(&P.mu);
    Pack *p = pack_of(use);
    bool ok = p && p->state == from;
    if (ok) p->state = to;
    zonda_mutex_unlock(&P.mu);
    return ok;
}

void pack_let_go(uint64_t use) { step(use, FULL, FREE); }
bool pack_ready(uint64_t use) { return step(use, FULL, FULL); }

bool pack_holds(uint64_t use) {
    zonda_mutex_lock(&P.mu);
    bool ok = pack_of(use) != NULL;
    zonda_mutex_unlock(&P.mu);
    return ok;
}

typedef struct { uint32_t w, h, cw, ch, y_stride, uv_stride; uint64_t bytes; } Packing;

static uint32_t aligned(uint32_t w) { return (w + ROW_ALIGN - 1) / ROW_ALIGN * ROW_ALIGN; }

// Y, then U, then V, each row at a multiple of ROW_ALIGN.
static Packing packing_of(const AVFrame *f) {
    Packing k = { .w = (uint32_t)f->width, .h = (uint32_t)f->height };
    k.cw = (k.w + 1) / 2;
    k.ch = (k.h + 1) / 2;
    k.y_stride = aligned(k.w);
    k.uv_stride = aligned(k.cw);
    k.bytes = (uint64_t)k.y_stride * k.h + 2 * (uint64_t)k.uv_stride * k.ch;
    return k;
}

PackAnswer pack_begin(const AVFrame *f, PackJob *job, uint64_t *until) {
    uint64_t bytes = packing_of(f).bytes;
    PackAnswer answer = PACK_NONE;
    zonda_mutex_lock(&P.mu);
    if (P.queue && P.held > zonda_mono_ns()) {
        *until = P.held;
        answer = PACK_LATER;
    } else if (P.queue) {
        Pack *to = NULL;
        for (int i = 0; i < P.count; i++) {
            Pack *one = &P.p[i];
            if (one->state == FREE && one->bytes >= bytes && (!to || one->bytes < to->bytes)) to = one;
        }
        if (to) {
            to->use = ++P.uses;
            to->state = WRITING;
            P.writing++;
            *job = (PackJob){ .use = to->use, .bytes = bytes, .queue = P.queue, .buffer = to->buffer };
            answer = PACK_GO;
        } else if (bytes <= PACKS_BYTES && (!P.wants || bytes < P.wants)) P.wants = bytes;
    }
    zonda_mutex_unlock(&P.mu);
    return answer;
}

static void pack_rows(uint8_t *to, uint32_t to_stride, const uint8_t *from, int stride, uint32_t w, uint32_t h) {
    for (uint32_t y = 0; y < h; y++) memcpy(to + (size_t)y * to_stride, from + (ptrdiff_t)y * stride, w);
}

// `f` is the one that `pack_begin` got. Takes no lock of ours.
bool pack_write(const PackJob *job, const AVFrame *f, Room *room) {
    if (room->size < job->bytes) {
        free(room->bytes);
        room->bytes = calloc(1, (size_t)job->bytes); // the ends of the rows go to the GPU too
        room->size = room->bytes ? job->bytes : 0;
    }
    if (!room->bytes) return false;
    Packing k = packing_of(f);
    uint8_t *u = room->bytes + (size_t)k.y_stride * k.h;
    pack_rows(room->bytes, k.y_stride, f->data[0], f->linesize[0], k.w, k.h);
    pack_rows(u, k.uv_stride, f->data[1], f->linesize[1], k.cw, k.ch);
    pack_rows(u + (size_t)k.uv_stride * k.ch, k.uv_stride, f->data[2], f->linesize[2], k.cw, k.ch);
    wgpuQueueWriteBuffer(job->queue, job->buffer, 0, room->bytes, (size_t)k.bytes);
    return true;
}

// `player_film_gpu` waits for this before it lets go of the buffer.
void pack_end(const PackJob *job, bool keep) {
    zonda_mutex_lock(&P.mu);
    Pack *p = pack_of(job->use);
    if (p) p->state = keep ? FULL : FREE;
    if (--P.writing == 0) zonda_cond_broadcast(&P.idle);
    zonda_mutex_unlock(&P.mu);
}

bool pack_take(uint64_t use, const AVFrame *f, uint64_t *buffer, uint64_t *y_stride, uint64_t *uv_stride) {
    zonda_mutex_lock(&P.mu);
    Pack *p = pack_of(use);
    bool ok = p && (p->state == FULL || p->state == TAKEN);
    if (ok) {
        p->state = TAKEN;
        *buffer = (uint64_t)(uintptr_t)p->buffer;
    }
    zonda_mutex_unlock(&P.mu);
    if (!ok) return false;
    Packing k = packing_of(f);
    *y_stride = k.y_stride;
    *uv_stride = k.uv_stride;
    return true;
}

// ---- For the UI thread

// From now on pictures are packed for `queue`. Another one, or 0 for none, waits for what is being written,
// at most a picture per lane, and lets go of every buffer: call it before the device goes.
void player_film_gpu(uint64_t queue) {
    void *to = (void *)(uintptr_t)queue;
    zonda_mutex_lock(&P.mu);
    if (to == P.queue) { zonda_mutex_unlock(&P.mu); return; }
    P.queue = NULL;
    while (P.writing) zonda_cond_wait(&P.idle, &P.mu);
    for (int i = 0; i < P.count; i++) wgpuBufferRelease(P.p[i].buffer);
    P.count = 0;
    P.bytes = P.wants = 0;
    P.queue = to;
    zonda_mutex_unlock(&P.mu);
    if (to) lanes_wake_starved();
}

// The size of a buffer that a lane waits for, or 0. Smaller ones that nobody uses make room for it.
uint64_t player_film_pack_wants(void) {
    zonda_mutex_lock(&P.mu);
    uint64_t wants = P.queue ? P.wants : 0;
    P.wants = 0;
    uint64_t idle = 0;
    int idlers = 0;
    for (int i = 0; i < P.count; i++) if (P.p[i].state == FREE && P.p[i].bytes < wants) { idle += P.p[i].bytes; idlers++; }
    if (P.count - idlers >= PACKS || wants > PACKS_BYTES - (P.bytes - idle)) wants = 0; // not even without them
    for (int i = 0; wants && i < P.count && (P.count == PACKS || wants > PACKS_BYTES - P.bytes);) {
        if (P.p[i].state != FREE || P.p[i].bytes >= wants) { i++; continue; }
        P.bytes -= P.p[i].bytes;
        wgpuBufferRelease(P.p[i].buffer);
        P.p[i] = P.p[--P.count];
    }
    zonda_mutex_unlock(&P.mu);
    return wants;
}

// Gives the lanes a WGPUBuffer of that size, made on the device of the queue, for COPY_SRC and COPY_DST. One
// that is too much is let go.
void player_film_pack_add(uint64_t buffer, uint64_t bytes) {
    if (!buffer) return;
    zonda_mutex_lock(&P.mu);
    bool ok = P.queue && P.count < PACKS && bytes <= PACKS_BYTES - P.bytes; // which is never more
    if (ok) { P.p[P.count++] = (Pack){ .buffer = (void *)(uintptr_t)buffer, .bytes = bytes }; P.bytes += bytes; }
    zonda_mutex_unlock(&P.mu);
    if (ok) lanes_wake_starved(); else wgpuBufferRelease((void *)(uintptr_t)buffer);
}

// The UI thread is about to give the GPU a frame and is done with that in `ns`.
// The lanes pack nothing before: it would wait for the processor, or for a lock that a lane has.
void player_film_hold(uint64_t ns) {
    zonda_mutex_lock(&P.mu);
    P.held = zonda_mono_ns() + ns;
    zonda_mutex_unlock(&P.mu);
}

// Everything that copies from the pictures taken so far was submitted: their buffers are free.
void player_film_submitted(void) {
    zonda_mutex_lock(&P.mu);
    bool any = false;
    for (int i = 0; i < P.count; i++) if (P.p[i].state == TAKEN) { P.p[i].state = FREE; any = true; }
    zonda_mutex_unlock(&P.mu);
    if (any) lanes_wake_starved();
}
