// The decode side of zview. One thread reads the file, one decodes pictures into a small queue the
// UI thread uploads from, and one decodes sound into the ring sound.c plays. Pictures are AVFrame
// references, so no plane is copied between the decoder and the GPU upload.
//
// Everything sits on one timeline in microseconds. It keeps counting when the file loops, and a
// seek starts a new epoch: whatever belongs to an older epoch is dropped where it is found.
#define _GNU_SOURCE
#include "player.h"

#include <errno.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdio.h>
#include <string.h>

#include <libavcodec/avcodec.h>
#include <libavformat/avformat.h>
#include <libswresample/swresample.h>
#include <libswscale/swscale.h>

uint64_t blood_linux_upload_external_yuv420(
    uint64_t host, uint64_t slot, const uint8_t *const planes[3], const uint32_t strides[3], uint32_t w, uint32_t h);

uint64_t blood_linux_next_shown_ns(uint64_t host, uint64_t *refresh_ns);

#define QUEUE 6
#define ENOUGH_US 1000000        // read ahead this much of each stream
#define MOST_BYTES (64 << 20)    // and never more than this in all
#define SOUND_WAIT_NS 700000000  // how long to wait for a sound server that never plays

typedef struct { AVFrame *f; int64_t us; } Picture;

typedef enum { DATA, SEEK, LOOP } Kind;
typedef struct Packet {
    struct Packet *next;
    AVPacket *p;    // DATA only
    Kind kind;
    uint64_t epoch;
    int64_t us;     // SEEK: the target. LOOP: where the next round starts on the timeline
} Packet;

typedef struct {
    int index;      // -1: the file has no such stream
    AVCodecContext *dec;
    AVRational tb;
    pthread_t thread;
    bool running;
    pthread_cond_t cv;
    Packet *head, *tail;
    int64_t bytes, ahead_us;
} Stream;

static struct {
    pthread_mutex_t mu;
    pthread_cond_t room;            // the reader and the picture decoder wait here for space
    AVFormatContext *fmt;
    Stream video, audio;
    pthread_t reader;
    bool started, quit, paced, sound;
    struct SwsContext *sws;
    struct SwrContext *swr;
    int64_t dur_us, start_us;

    Picture q[QUEUE];
    int head, count;
    int64_t seek_us;                // -1: none waiting for the reader
    _Atomic uint64_t epoch;         // written under mu
    bool playing;

    // The clock: the sound being heard, or the monotonic clock when there is no sound.
    uint64_t gate;                  // changes at every pause, resume and seek
    int64_t floor_us;               // where that gate opened; the clock never reads less
    bool wall;                      // wall_* are set for this gate
    int64_t wall_us;
    uint64_t wall_ns, waiting_since;
    uint64_t shown_epoch;
    int64_t shown_us;

    bool log_flashes, bright;
    atomic_uint_fast64_t decoded, uploads, skipped;
} Z = { .mu = PTHREAD_MUTEX_INITIALIZER, .room = PTHREAD_COND_INITIALIZER, .seek_us = -1, .epoch = 1,
        .video = { .cv = PTHREAD_COND_INITIALIZER }, .audio = { .cv = PTHREAD_COND_INITIALIZER } };

// ---- Packet queues (under mu)

static int64_t packet_us(const Stream *s, const AVPacket *p) {
    return p->duration > 0 ? av_rescale_q(p->duration, s->tb, AV_TIME_BASE_Q) : 0;
}

static void push(Stream *s, Kind kind, AVPacket *p, int64_t us) {
    if (s->index < 0) { av_packet_free(&p); return; }
    Packet *k = av_mallocz(sizeof(*k));
    if (!k) { av_packet_free(&p); return; }
    *k = (Packet){ .p = p, .kind = kind, .epoch = Z.epoch, .us = us };
    if (s->tail) s->tail->next = k; else s->head = k;
    s->tail = k;
    if (p) { s->bytes += p->size; s->ahead_us += packet_us(s, p); }
    pthread_cond_signal(&s->cv);
}

static Packet *take(Stream *s) {
    Packet *k = s->head;
    if (!k) return NULL;
    s->head = k->next;
    if (!s->head) s->tail = NULL;
    if (k->p) { s->bytes -= k->p->size; s->ahead_us -= packet_us(s, k->p); }
    return k;
}

static void drop(Packet *k) {
    if (!k) return;
    av_packet_free(&k->p);
    av_free(k);
}

static void clear(Stream *s) { while (s->head) drop(take(s)); }

static bool enough(const Stream *s) { return s->index < 0 || s->ahead_us >= ENOUGH_US; }

static void flush_pictures(void) {
    while (Z.count) { av_frame_free(&Z.q[Z.head].f); Z.head = (Z.head + 1) % QUEUE; Z.count--; }
}

// Waits for the next packet of the current epoch. NULL: quit.
static Packet *next_packet(Stream *s) {
    pthread_mutex_lock(&Z.mu);
    Packet *k = NULL;
    while (!Z.quit) {
        k = take(s);
        if (k && k->epoch == Z.epoch) break;
        if (k) { drop(k); k = NULL; continue; }
        pthread_cond_wait(&s->cv, &Z.mu);
    }
    if (Z.quit) { drop(k); k = NULL; }
    pthread_cond_broadcast(&Z.room);
    pthread_mutex_unlock(&Z.mu);
    return k;
}

// ---- Reader

static void *read_main(void *arg) {
    (void)arg;
    int64_t base = 0;
    for (;;) {
        pthread_mutex_lock(&Z.mu);
        while (!Z.quit && Z.seek_us < 0 &&
               ((enough(&Z.video) && enough(&Z.audio)) || Z.video.bytes + Z.audio.bytes >= MOST_BYTES))
            pthread_cond_wait(&Z.room, &Z.mu);
        bool quit = Z.quit;
        int64_t seek = Z.seek_us;
        Z.seek_us = -1;
        uint64_t epoch = Z.epoch;
        if (seek >= 0) {
            clear(&Z.video); clear(&Z.audio);
            push(&Z.video, SEEK, NULL, seek);
            push(&Z.audio, SEEK, NULL, seek);
            base = 0;
        }
        pthread_mutex_unlock(&Z.mu);
        if (quit) return NULL;
        if (seek >= 0) av_seek_frame(Z.fmt, -1, seek + Z.start_us, AVSEEK_FLAG_BACKWARD);

        AVPacket *p = av_packet_alloc();
        int r = p ? av_read_frame(Z.fmt, p) : AVERROR(ENOMEM);
        if (r < 0) {
            av_packet_free(&p);
            if (r != AVERROR_EOF) { fprintf(stderr, "zview: read failed: %s\n", av_err2str(r)); return NULL; }
            // Go round again on the same timeline, so playback runs through the join.
            av_seek_frame(Z.fmt, -1, Z.start_us, AVSEEK_FLAG_BACKWARD);
            base += Z.dur_us;
        } else if (p->stream_index != Z.video.index && p->stream_index != Z.audio.index) {
            av_packet_free(&p);
            continue;
        }
        pthread_mutex_lock(&Z.mu);
        if (Z.epoch != epoch) av_packet_free(&p);
        else if (r < 0) { push(&Z.video, LOOP, NULL, base); push(&Z.audio, LOOP, NULL, base); }
        else push(p->stream_index == Z.video.index ? &Z.video : &Z.audio, DATA, p, 0);
        pthread_mutex_unlock(&Z.mu);
    }
}

// ---- Pictures

// Everything the shader does not take as is (other pixel formats, matrices or ranges) becomes
// 4:2:0 BT.709 limited range here. Takes ownership of `in`.
static AVFrame *to_yuv420(AVFrame *in) {
    bool m709 = in->colorspace == AVCOL_SPC_BT709 || (in->colorspace == AVCOL_SPC_UNSPECIFIED && in->height >= 720);
    if (in->format == AV_PIX_FMT_YUV420P && m709 && in->color_range != AVCOL_RANGE_JPEG) return in;
    AVFrame *out = av_frame_alloc();
    if (out) {
        out->format = AV_PIX_FMT_YUV420P; out->width = in->width; out->height = in->height;
        out->colorspace = AVCOL_SPC_BT709; out->color_range = AVCOL_RANGE_MPEG;
        out->color_primaries = in->color_primaries; out->color_trc = in->color_trc;
        if (!Z.sws) Z.sws = sws_alloc_context();
        if (!Z.sws || av_frame_get_buffer(out, 0) < 0 || sws_scale_frame(Z.sws, out, in) < 0) av_frame_free(&out);
    }
    av_frame_free(&in);
    return out;
}

// Waits for room when paced; replaces the newest picture when not.
static void offer(AVFrame *f, int64_t us, uint64_t epoch) {
    pthread_mutex_lock(&Z.mu);
    if (Z.paced) while (Z.count == QUEUE && !Z.quit && Z.epoch == epoch) pthread_cond_wait(&Z.room, &Z.mu);
    if (Z.quit || Z.epoch != epoch) { pthread_mutex_unlock(&Z.mu); av_frame_free(&f); return; }
    if (!Z.paced && Z.count) { flush_pictures(); atomic_fetch_add(&Z.skipped, 1); }
    Z.q[(Z.head + Z.count) % QUEUE] = (Picture){ f, us };
    Z.count++;
    pthread_mutex_unlock(&Z.mu);
}

static void receive_pictures(int64_t base, int64_t *from, uint64_t epoch) {
    for (;;) {
        AVFrame *f = av_frame_alloc();
        if (!f || avcodec_receive_frame(Z.video.dec, f) < 0) { av_frame_free(&f); return; }
        int64_t us = av_rescale_q(f->best_effort_timestamp, Z.video.tb, AV_TIME_BASE_Q) - Z.start_us;
        int64_t len = f->duration > 0 ? av_rescale_q(f->duration, Z.video.tb, AV_TIME_BASE_Q) : 0;
        atomic_fetch_add(&Z.decoded, 1);
        if (us + len <= *from) { av_frame_free(&f); continue; }
        *from = INT64_MIN;
        f = to_yuv420(f);
        if (f) offer(f, base + us, epoch);
    }
}

static void *video_main(void *arg) {
    (void)arg;
    int64_t base = 0, from = INT64_MIN;
    for (Packet *k; (k = next_packet(&Z.video)); drop(k)) {
        if (k->kind != SEEK) avcodec_send_packet(Z.video.dec, k->p); // LOOP sends NULL: drain
        if (k->kind != SEEK) receive_pictures(base, &from, k->epoch);
        if (k->kind == DATA) continue;
        avcodec_flush_buffers(Z.video.dec);
        base = k->kind == LOOP ? k->us : 0;
        from = k->kind == SEEK ? k->us : INT64_MIN;
    }
    return NULL;
}

// ---- Sound

// Writes to the ring as it drains. False: a seek or quit made these samples stale.
static bool feed(const float *stereo, int64_t frames, uint64_t epoch) {
    while (frames > 0) {
        if (atomic_load(&Z.epoch) != epoch) return false;
        uint32_t n = sound_space();
        if (n > frames) n = (uint32_t)frames;
        if (n == 0) {
            struct timespec t = { 0, 5000000 };
            nanosleep(&t, NULL);
            continue;
        }
        sound_write(stereo, n);
        if (stereo) stereo += (size_t)n * 2;
        frames -= n;
    }
    return true;
}

static void start_segment(uint64_t epoch, int64_t frame) {
    while (!sound_segment(epoch, frame) && atomic_load(&Z.epoch) == epoch) {
        struct timespec t = { 0, 5000000 };
        nanosleep(&t, NULL);
    }
}

static int64_t to_frames(int64_t us) { return av_rescale(us, SOUND_RATE, 1000000); }

// `next` is the timeline frame the ring is filled up to. Gaps become silence and overlaps are cut,
// so a sample's place in the ring is always its time.
static void receive_sound(int64_t base, int64_t *next, uint64_t epoch) {
    AVFrame *f = av_frame_alloc();
    float *buf = NULL;
    unsigned cap = 0;
    while (f && avcodec_receive_frame(Z.audio.dec, f) >= 0) {
        const AVChannelLayout stereo = AV_CHANNEL_LAYOUT_STEREO;
        if (!Z.swr && (swr_alloc_set_opts2(&Z.swr, &stereo, AV_SAMPLE_FMT_FLT, SOUND_RATE,
                                           &f->ch_layout, f->format, f->sample_rate, 0, NULL) < 0 || swr_init(Z.swr) < 0)) break;
        int64_t held = swr_get_delay(Z.swr, SOUND_RATE);
        int most = swr_get_out_samples(Z.swr, f->nb_samples);
        av_fast_malloc(&buf, &cap, (size_t)(most > 0 ? most : 0) * 2 * sizeof(float));
        if (!buf || most <= 0) continue;
        uint8_t *out[1] = { (uint8_t *)buf };
        int64_t n = swr_convert(Z.swr, out, most, (const uint8_t *const *)f->extended_data, f->nb_samples);
        if (n <= 0) continue;
        int64_t at = to_frames(base + av_rescale_q(f->best_effort_timestamp, Z.audio.tb, AV_TIME_BASE_Q) - Z.start_us) - held;
        int64_t gap = at - *next;
        const float *p = buf;
        if (gap > -8 && gap < 8) gap = 0; // timestamps round; do not chop the sound for it
        if (gap > 0) { if (!feed(NULL, gap, epoch)) break; *next += gap; }
        if (gap < 0) { int64_t cut = -gap < n ? -gap : n; p += cut * 2; n -= cut; }
        if (!feed(p, n, epoch)) break;
        *next += n;
    }
    av_free(buf);
    av_frame_free(&f);
}

static void *audio_main(void *arg) {
    (void)arg;
    int64_t base = 0, next = 0;
    start_segment(atomic_load(&Z.epoch), 0);
    for (Packet *k; (k = next_packet(&Z.audio)); drop(k)) {
        if (k->kind != SEEK) avcodec_send_packet(Z.audio.dec, k->p);
        if (k->kind != SEEK) receive_sound(base, &next, k->epoch);
        if (k->kind == DATA) continue;
        avcodec_flush_buffers(Z.audio.dec);
        swr_free(&Z.swr);
        base = k->kind == LOOP ? k->us : 0;
        if (k->kind == SEEK) {
            next = to_frames(k->us);
            start_segment(k->epoch, next);
        } else if (to_frames(base) > next && feed(NULL, to_frames(base) - next, k->epoch)) {
            next = to_frames(base); // sound that ends before the picture
        }
    }
    return NULL;
}

// ---- Clock (under mu)

static int64_t clock_at(uint64_t at_ns) {
    int64_t us = Z.floor_us;
    if (!Z.playing) return us;
    if (Z.wall) us = Z.wall_us + ((int64_t)at_ns - (int64_t)Z.wall_ns) / 1000;
    else if (!Z.sound || !sound_heard(Z.gate, at_ns, &us)) us = Z.floor_us;
    return us > Z.floor_us ? us : Z.floor_us;
}

static void open_gate(int64_t floor_us) {
    Z.gate++;
    Z.floor_us = floor_us;
    Z.wall = false;
    Z.waiting_since = 0;
    sound_gate(Z.gate, Z.playing && Z.sound, Z.epoch);
}

// Without sound the clock starts with the first picture. A sound server that never asks for
// samples counts as no sound, or the picture would wait for it forever.
static void start_wall_clock(uint64_t now) {
    if (!Z.playing || Z.wall || !Z.count) return;
    int64_t us;
    if (Z.sound) {
        if (sound_heard(Z.gate, now, &us)) return;
        if (!Z.waiting_since) Z.waiting_since = now;
        if (now - Z.waiting_since < SOUND_WAIT_NS) return;
        fprintf(stderr, "zview: the sound output does not play, going on without it\n");
        Z.sound = false;
        sound_gate(Z.gate, false, Z.epoch);
    }
    Z.wall = true;
    Z.wall_us = Z.floor_us;
    Z.wall_ns = now;
}

// ---- What the app calls

static int open_stream(Stream *s, enum AVMediaType type) {
    const AVCodec *codec = NULL;
    int r = s->index = av_find_best_stream(Z.fmt, type, -1, -1, &codec, 0);
    if (r < 0) { s->index = -1; return r; }
    const AVStream *st = Z.fmt->streams[s->index];
    s->tb = st->time_base;
    s->dec = avcodec_alloc_context3(codec);
    if (!s->dec) return AVERROR(ENOMEM);
    s->dec->pkt_timebase = s->tb;
    s->dec->thread_count = type == AVMEDIA_TYPE_VIDEO ? 0 : 1;
    r = avcodec_parameters_to_context(s->dec, st->codecpar);
    return r < 0 ? r : avcodec_open2(s->dec, codec, NULL);
}

// Returns 1 when the file is open and decoding. `sound`: 0 none, 1 on, 2 muted but still the clock.
// `paced` keeps to the file's timing; otherwise the decoder runs flat out, without sound, and the
// UI takes the newest picture.
uint64_t zview_open(const uint8_t *path, uint64_t len, uint64_t paced, uint64_t sound) {
    char p[4096];
    if (Z.started || len == 0 || len >= sizeof(p)) return 0;
    memcpy(p, path, len); p[len] = 0;
    int r = avformat_open_input(&Z.fmt, p, NULL, NULL);
    if (r >= 0) r = avformat_find_stream_info(Z.fmt, NULL);
    if (r >= 0) r = open_stream(&Z.video, AVMEDIA_TYPE_VIDEO);
    if (r < 0) { fprintf(stderr, "zview: %s: %s\n", p, av_err2str(r)); return 0; }
    Z.audio.index = -1;
    if (paced && sound && open_stream(&Z.audio, AVMEDIA_TYPE_AUDIO) < 0) Z.audio.index = -1;
    for (int i = 0; i < (int)Z.fmt->nb_streams; i++)
        if (i != Z.video.index && i != Z.audio.index) Z.fmt->streams[i]->discard = AVDISCARD_ALL;
    Z.start_us = Z.fmt->start_time == AV_NOPTS_VALUE ? 0 : Z.fmt->start_time;
    Z.dur_us = Z.fmt->duration > 0 ? Z.fmt->duration : 1;
    Z.paced = paced != 0;
    Z.playing = true;
    if (Z.audio.index >= 0) Z.sound = sound_open(sound == 2);
    if (!Z.sound) Z.audio.index = -1;
    open_gate(0);
    Z.started = pthread_create(&Z.reader, NULL, read_main, NULL) == 0;
    Z.video.running = Z.started && pthread_create(&Z.video.thread, NULL, video_main, NULL) == 0;
    if (Z.sound) Z.audio.running = pthread_create(&Z.audio.thread, NULL, audio_main, NULL) == 0;
    return Z.started && Z.video.running;
}

void zview_close(void) {
    if (!Z.started) return;
    pthread_mutex_lock(&Z.mu);
    Z.quit = true;
    Z.epoch++; // stops a thread that is feeding the ring
    pthread_cond_broadcast(&Z.room);
    pthread_cond_broadcast(&Z.video.cv);
    pthread_cond_broadcast(&Z.audio.cv);
    pthread_mutex_unlock(&Z.mu);
    pthread_join(Z.reader, NULL);
    if (Z.video.running) pthread_join(Z.video.thread, NULL);
    if (Z.audio.running) pthread_join(Z.audio.thread, NULL);
    sound_close();
    flush_pictures();
    clear(&Z.video); clear(&Z.audio);
    avcodec_free_context(&Z.video.dec);
    avcodec_free_context(&Z.audio.dec);
    avformat_close_input(&Z.fmt);
    sws_free_context(&Z.sws);
    swr_free(&Z.swr);
    Z.started = false;
}

// For measuring sync from outside: names the moment each picture that turns from dark to bright is
// expected on the screen, on the monotonic clock.
void zview_log_flashes(void) { Z.log_flashes = true; }

static void note_flash(const AVFrame *f, uint64_t shown_ns) {
    bool bright = f->data[0][(size_t)f->linesize[0] * (size_t)(f->height / 2) + (size_t)(f->width / 2)] > 128;
    if (bright && !Z.bright) fprintf(stderr, "flash %llu %lld\n", (unsigned long long)shown_ns, (long long)Z.shown_us);
    Z.bright = bright;
}

// Uploads the picture due in the refresh the next frame will be on screen for, when it is not the
// one already shown. The compositor says when that is; `shown_ns` and `refresh_ns` stand in until it
// does. Returns the time the upload took in ns, or 0 when nothing was due.
uint64_t zview_pump(uint64_t host, uint64_t slot, uint64_t shown_ns, uint64_t refresh_ns) {
    uint64_t told = blood_linux_next_shown_ns(host, &refresh_ns);
    if (told) shown_ns = told;
    // Aim at the middle of the refresh: at an edge, a picture could land on either side of it.
    uint64_t aim_ns = shown_ns + refresh_ns / 2;
    pthread_mutex_lock(&Z.mu);
    AVFrame *due = NULL;
    start_wall_clock(mono_ns());
    int64_t t = clock_at(aim_ns);
    // The first picture after a seek shows at once, playing or not.
    while (Z.count && (!Z.paced || Z.q[Z.head].us <= t || Z.shown_epoch != Z.epoch)) {
        if (due) { av_frame_free(&due); atomic_fetch_add(&Z.skipped, 1); }
        due = Z.q[Z.head].f;
        Z.shown_us = Z.q[Z.head].us;
        Z.shown_epoch = Z.epoch;
        Z.head = (Z.head + 1) % QUEUE;
        Z.count--;
    }
    if (due) { pthread_cond_broadcast(&Z.room); sound_picture_shown(Z.epoch, shown_ns); }
    pthread_mutex_unlock(&Z.mu);
    if (!due) return 0;
    if (Z.log_flashes) note_flash(due, shown_ns);
    uint64_t t0 = mono_ns();
    const uint8_t *const planes[3] = { due->data[0], due->data[1], due->data[2] };
    const uint32_t strides[3] = { (uint32_t)due->linesize[0], (uint32_t)due->linesize[1], (uint32_t)due->linesize[2] };
    uint64_t ok = blood_linux_upload_external_yuv420(host, slot, planes, strides, (uint32_t)due->width, (uint32_t)due->height);
    uint64_t took = mono_ns() - t0;
    av_frame_free(&due);
    if (!ok) return 0;
    atomic_fetch_add(&Z.uploads, 1);
    return took ? took : 1;
}

void zview_set_playing(uint64_t on) {
    pthread_mutex_lock(&Z.mu);
    int64_t us = clock_at(mono_ns());
    Z.playing = on != 0;
    open_gate(us);
    pthread_mutex_unlock(&Z.mu);
}

void zview_seek(uint64_t ms) {
    pthread_mutex_lock(&Z.mu);
    flush_pictures();
    int64_t us = (int64_t)ms * 1000;
    Z.seek_us = us < Z.dur_us ? us : Z.dur_us - 1;
    Z.epoch++;
    open_gate(Z.seek_us);
    pthread_cond_broadcast(&Z.room);
    pthread_mutex_unlock(&Z.mu);
}

uint64_t zview_position_ms(void) {
    pthread_mutex_lock(&Z.mu);
    int64_t us = Z.shown_epoch == Z.epoch ? Z.shown_us : Z.floor_us;
    pthread_mutex_unlock(&Z.mu);
    return (uint64_t)((us % Z.dur_us) / 1000);
}

uint64_t zview_duration_ms(void) { return (uint64_t)(Z.dur_us / 1000); }
uint64_t zview_width(void) { return Z.video.dec ? (uint64_t)Z.video.dec->width : 0; }
uint64_t zview_height(void) { return Z.video.dec ? (uint64_t)Z.video.dec->height : 0; }
uint64_t zview_decoded(void) { return atomic_load(&Z.decoded); }
uint64_t zview_skipped(void) { return atomic_load(&Z.skipped); }
uint64_t zview_has_sound(void) { pthread_mutex_lock(&Z.mu); bool s = Z.sound; pthread_mutex_unlock(&Z.mu); return s; }
uint64_t zview_underruns(void) { return sound_underruns(); }

// The headless run has no display to wait for, so it keeps its own 120 Hz deadline.
void zview_sleep_until(uint64_t ns) {
    struct timespec t = { (time_t)(ns / 1000000000uLL), (long)(ns % 1000000000uLL) };
    while (clock_nanosleep(CLOCK_MONOTONIC, TIMER_ABSTIME, &t, NULL) == EINTR) {}
}
