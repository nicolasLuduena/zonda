// desk-beep-probe: listens to the desk's virtual speaker monitor and prints the monotonic
// timestamp (ns) of each beep onset: "beep NS delay D n N".
#define _GNU_SOURCE
#include <math.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <pipewire/pipewire.h>
#include <spa/param/audio/format-utils.h>

static struct pw_main_loop *loop;
static struct pw_stream *st;
static long quiet = 1 << 20;
static float thresh = 0.02f;

static void on_process(void *arg) {
    (void)arg;
    struct pw_time t;
    pw_stream_get_time_n(st, &t, sizeof t);
    struct pw_buffer *b = pw_stream_dequeue_buffer(st);
    if (!b) return;
    const float *s = b->buffer->datas[0].data;
    unsigned n = b->buffer->datas[0].chunk->size / 4;
    // Monitor captures the previous cycle: subtract one buffer plus reported delay.
    long long delay_ns = (t.rate.denom > 0)
        ? (long long)(t.delay * 1000000000LL * t.rate.num / t.rate.denom)
        : 0LL;
    long long first = t.now - (long long)n * 1000000000LL / 48000LL - delay_ns;
    for (unsigned i = 0; s && i < n; i++) {
        if (fabsf(s[i]) > thresh) {
            if (quiet > 4800) {
                long long ns = first + (long long)i * 1000000000LL / 48000LL;
                printf("beep %lld delay %lld n %u\n", ns, (long long)t.delay, n);
                fflush(stdout);
            }
            quiet = 0;
        } else {
            quiet++;
        }
    }
    pw_stream_queue_buffer(st, b);
}

static const struct pw_stream_events ev = {
    PW_VERSION_STREAM_EVENTS,
    .process = on_process,
};

static void quit(void *d, int s) {
    (void)d;
    (void)s;
    pw_main_loop_quit(loop);
}

int main(int argc, char **argv) {
    pw_init(&argc, &argv);
    if (argc > 1) thresh = strtof(argv[1], NULL);
    loop = pw_main_loop_new(NULL);
    pw_loop_add_signal(pw_main_loop_get_loop(loop), SIGTERM, quit, NULL);
    pw_loop_add_signal(pw_main_loop_get_loop(loop), SIGINT, quit, NULL);

    st = pw_stream_new_simple(
        pw_main_loop_get_loop(loop),
        "desk-beep-probe",
        pw_properties_new(
            PW_KEY_MEDIA_TYPE, "Audio",
            PW_KEY_MEDIA_CATEGORY, "Capture",
            PW_KEY_STREAM_CAPTURE_SINK, "true",
            PW_KEY_TARGET_OBJECT, "desk-speaker",
            PW_KEY_NODE_LATENCY, "256/48000",
            NULL
        ),
        &ev,
        NULL
    );

    uint8_t mem[1024];
    struct spa_pod_builder pb = SPA_POD_BUILDER_INIT(mem, sizeof mem);
    const struct spa_pod *p[1] = {
        spa_format_audio_raw_build(
            &pb,
            SPA_PARAM_EnumFormat,
            &SPA_AUDIO_INFO_RAW_INIT(
                .format = SPA_AUDIO_FORMAT_F32,
                .rate = 48000,
                .channels = 1
            )
        )
    };
    pw_stream_connect(
        st,
        PW_DIRECTION_INPUT,
        PW_ID_ANY,
        PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_MAP_BUFFERS | PW_STREAM_FLAG_RT_PROCESS,
        p,
        1
    );
    pw_main_loop_run(loop);
    pw_stream_destroy(st);
    pw_main_loop_destroy(loop);
    pw_deinit();
    return 0;
}
