// Listens to the default speaker's monitor and names the moments, on the monotonic clock, at which each
// sound starts ("beep NS") and at which it ended ("quiet NS", said 0.1 s later). `sync` compares them
// with the pictures. "lost NS MS": from NS on the speaker played nothing for MS, because a process of
// the sound server or its clients got no processor in time. It asks for buffers as long as the
// player's, since the shortest that anyone asks for is what all of them get.
#define _GNU_SOURCE
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <signal.h>
#include <pipewire/pipewire.h>
#include <spa/param/audio/format-utils.h>
static struct pw_main_loop *loop;
static struct pw_stream *st;
static long quiet_thresh = 4800; // samples of silence before reporting "quiet" (default 100 ms at 48 kHz)
static long quiet = 1 << 20; // samples since the last one that was loud
static long long ended, expect; // when that one was over, and when the next buffer is due (0: not known)
static void on_process(void *arg) {
    (void)arg;
    struct pw_time t;
    int have_time = pw_stream_get_time_n(st, &t, sizeof t) == 0 && t.rate.denom > 0;
    struct pw_buffer *b = pw_stream_dequeue_buffer(st);
    if (!b) return;
    if (have_time) {
        const float *s = b->buffer->datas[0].data;
        unsigned n = b->buffer->datas[0].chunk->size / 4;
        // A monitor hands over the cycle before this one: checked by playing beeps at known times, where
        // the lag was exactly one buffer at both 256 and 1024 frames.
        __int128 delay_ns = ((__int128)t.delay * 1000000000LL * t.rate.num) / t.rate.denom;
        long long first = (long long)((__int128)t.now - (__int128)n * 1000000000LL / 48000 - delay_ns);
        if (expect && first - expect > 1000000) printf("lost %lld %.1f\n", expect, (first - expect) / 1e6);
        expect = first + n * 1000000000LL / 48000;
        for (unsigned i = 0; s && i < n; i++) {
            long long at = first + i * 1000000000LL / 48000;
            if (fabsf(s[i]) > 0.02f) { if (quiet > quiet_thresh) printf("beep %lld\n", at); quiet = 0; ended = at + 1000000000LL / 48000; }
            else if (++quiet == quiet_thresh) printf("quiet %lld\n", ended);
        }
        fflush(stdout);
    } else expect = 0;
    pw_stream_queue_buffer(st, b);
}
static void on_state_changed(void *arg, enum pw_stream_state old, enum pw_stream_state state, const char *error) {
    (void)arg; (void)error;
    if (state == PW_STREAM_STATE_ERROR || (old != PW_STREAM_STATE_UNCONNECTED && state == PW_STREAM_STATE_UNCONNECTED))
        pw_main_loop_quit(loop);
}
static const struct pw_stream_events ev = { PW_VERSION_STREAM_EVENTS, .state_changed = on_state_changed, .process = on_process };
static void quit(void *d, int s) { (void)d; (void)s; pw_main_loop_quit(loop); }
int main(int argc, char **argv) {
    if (argc > 1) {
        long v = strtol(argv[1], NULL, 10);
        if (v >= 48 && v <= 480000) quiet_thresh = v;
    }
    pw_init(&argc, &argv);
    loop = pw_main_loop_new(NULL);
    if (!loop) return 1;
    pw_loop_add_signal(pw_main_loop_get_loop(loop), SIGTERM, quit, NULL);
    pw_loop_add_signal(pw_main_loop_get_loop(loop), SIGINT, quit, NULL);
    st = pw_stream_new_simple(pw_main_loop_get_loop(loop), "syncprobe", pw_properties_new(PW_KEY_MEDIA_TYPE, "Audio",
        PW_KEY_MEDIA_CATEGORY, "Capture", PW_KEY_STREAM_CAPTURE_SINK, "true", PW_KEY_NODE_LATENCY, "512/48000", NULL), &ev, NULL);
    if (!st) { pw_main_loop_destroy(loop); return 1; }
    uint8_t mem[1024];
    struct spa_pod_builder pb = SPA_POD_BUILDER_INIT(mem, sizeof mem);
    const struct spa_pod *p[1] = { spa_format_audio_raw_build(&pb, SPA_PARAM_EnumFormat,
        &SPA_AUDIO_INFO_RAW_INIT(.format = SPA_AUDIO_FORMAT_F32, .rate = 48000, .channels = 1)) };
    if (pw_stream_connect(st, PW_DIRECTION_INPUT, PW_ID_ANY, PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_MAP_BUFFERS | PW_STREAM_FLAG_RT_PROCESS, p, 1) < 0) {
        pw_stream_destroy(st);
        pw_main_loop_destroy(loop);
        return 1;
    }
    pw_main_loop_run(loop);
    pw_stream_destroy(st);
    pw_main_loop_destroy(loop);
    return 0;
}
