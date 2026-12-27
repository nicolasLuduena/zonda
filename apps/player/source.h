// A media file open for its pictures or for its sound, and that sound as 48 kHz stereo. decode.c and
// mixer.c read through this; each Source has one thread.
//
// The seeks, the first sample's place and the resampler calls repeat crates/zonda-media (decode.rs,
// audio.rs) step by step. At other sample rates than 48 kHz they decide the samples' exact values.
#pragma once
#include "media.h"

#include <libavcodec/avcodec.h>
#include <libavformat/avformat.h>
#include <libswresample/swresample.h>

#define TICKS 705600000LL // per second
#define SAMPLE_TICKS (TICKS / SOUND_RATE)
#define MAX_DIM 8192
#define MAX_CODED_DIM 16384
// Coded pixel area cap (67,108,864 px): allows panoramic >8K video such as 16384x4096 or 8448x4320
// while blocking hostile multi-hundred-MiB frames (e.g. 16384x12288) before allocation.
#define MAX_CODED_PIXELS ((uint64_t)MAX_DIM * (uint64_t)MAX_DIM)

typedef struct {
    AVFormatContext *fmt;
    AVCodecContext *dec;
    AVPacket *packet;
    int stream;
    AVRational tb;
    int64_t start;      // the stream's first time stamp, in ticks
    bool drained;       // the end of the file was sent to the decoder
    bool fed;           // the decoder got some of the stream
    // Why there is nothing to play, or no more of it, as FFmpeg has it. AVERROR_STREAM_NOT_FOUND: the file has
    // no such stream. 0: it just ended.
    int error;
    // Whether what is decoded is still wanted. Asked between packets.
    bool (*gone)(const void *who, uint64_t job);
    const void *who;
    uint64_t job;
} Source;

// `threads`: for the decoder, 0 for as many as fit the machine. False: there is nothing to play, and
// `*s` is empty but for `gone`, `who`, `job` and `error`.
bool source_open(Source *s, const char *path, enum AVMediaType type, int threads);
// Same as `source_open`, enforcing optional `max_pixels` (0 = FFmpeg default) and `AVIOInterruptCB`
// during open, stream probing, and decoding.
bool source_open_bounded(
    Source *s, const char *path, enum AVMediaType type, int threads,
    uint64_t max_pixels, const AVIOInterruptCB *interrupt_cb
);
bool source_open_mem(Source *s, const uint8_t *data, size_t len, enum AVMediaType type, int threads);
void source_close(Source *s);
// Whether two looks at a path found the same file, with the same content.
bool same_file(const zonda_file_id *a, const zonda_file_id *b);
// Goes to the last keyframe at or before `at`, in ticks from the stream's start.
bool source_seek(Source *s, int64_t at);
// Decodes the next frame of the stream. False: there are no more, or they are not wanted any more.
bool source_next(Source *s, AVFrame *f);
// The frame's time in ticks from the stream's start. One without a time stamp follows the last by `step`.
bool frame_time(const Source *s, const AVFrame *f, bool any, int64_t last, int64_t step, int64_t *out);

// Display-matrix orientation shared by decode.c and hover.c.
typedef struct { bool transpose, reverse_columns, reverse_rows; } Turned;
Turned turned_by(const AVStream *st);
void turn_plane(uint8_t *to, int to_stride, const uint8_t *from, int stride, int w, int h, Turned t);

static inline bool valid_yuv420_planes(const AVFrame *f) {
    if (!f || f->width <= 0 || f->height <= 0) return false;
    int cw = f->width / 2 + (f->width & 1);
    return f->data[0] && f->data[1] && f->data[2] &&
        f->linesize[0] >= f->width && f->linesize[1] >= cw && f->linesize[2] >= cw;
}

// The samples `from` to `until` of a file's sound, counted at 48 kHz from the stream's start.
typedef struct Decoding {
    Source src;
    struct SwrContext *swr;
    int format, rate;           // what swr was made for, with `layout`
    AVChannelLayout layout;
    float *buf;
    unsigned cap;
    int64_t from, until;
    int64_t early;              // ticks to start before `from`. 0: 100 ms, as Rust does
    int64_t at;                 // the sample that comes out next. Counted, not read from time stamps: Rust does the same
    bool any, seeked;           // whether a frame was decoded, and whether that was after a seek
    // Takes the samples inside the window, in order. They may be changed in place. False: no more are wanted.
    bool (*sink)(void *to, float *stereo, int64_t frames);
    void *to;
} Decoding;

typedef enum { MORE, ENDED, MISSED, BROKEN } Decoded;

// Opens `path` a little before `from` (see `early`), because a decoder needs some sound before a cut.
bool decoding_open(Decoding *d, const char *path);
// Opens an in-memory audio buffer (`data[0..len]`). `data` must outlive `d`.
bool decoding_open_mem(Decoding *d, const uint8_t *data, size_t len);
// Decodes on until `d->at` moves, or there is no more. MISSED: the seek went past `from`, and nothing was
// handed over yet.
Decoded decoding_step(Decoding *d, AVFrame *f);
// After ENDED: hands over what the resampler still holds.
void decoding_flush(Decoding *d);
// After MISSED: starts over at the beginning of the file.
bool decoding_restart(Decoding *d, const char *path);
void decoding_close(Decoding *d);
