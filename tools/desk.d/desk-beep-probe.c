// desk-beep-probe: listens to the desk's virtual speaker monitor and prints the monotonic
// timestamp (ns) of each beep onset: "beep NS delay D n N".
#define _GNU_SOURCE
#include <limits.h>
#include <math.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <pipewire/pipewire.h>
#include <spa/param/audio/format-utils.h>

static int desk_beep_compute_first_ns(const struct pw_time *t, unsigned n, long long *out_first) {
    if (!t || !out_first || t->rate.denom <= 0) return 0;
    // Monitor captures the previous cycle: subtract one buffer plus reported delay.
    __int128 delay_ns = ((__int128)t->delay * 1000000000LL * t->rate.num) / t->rate.denom;
    __int128 first128 = (__int128)t->now - (__int128)n * 1000000000LL / 48000LL - delay_ns;
    if (first128 < (__int128)LLONG_MIN || first128 > (__int128)LLONG_MAX) return 0;
    *out_first = (long long)first128;
    return 1;
}

static int desk_beep_process_buffer(const struct pw_time *t, int time_rc,
                                    const uint8_t *buf_data, uint32_t maxsize,
                                    uint32_t offset, uint32_t size,
                                    float thresh_val, long *quiet_state, FILE *out) {
    if (time_rc != 0 || !t || t->rate.denom <= 0 || !buf_data || !quiet_state || !out) return 0;
    if (offset > maxsize) return 0;
    uint32_t avail = maxsize - offset;
    uint32_t bytes = size <= avail ? size : avail;
    unsigned n = bytes / (unsigned)sizeof(float);
    long long first = 0;
    if (!desk_beep_compute_first_ns(t, n, &first)) return 0;
    const uint8_t *base = buf_data + offset;
    for (unsigned i = 0; i < n; i++) {
        float sample = 0.0f;
        memcpy(&sample, base + (size_t)i * sizeof(float), sizeof(float));
        if (fabsf(sample) > thresh_val) {
            if (*quiet_state > 4800) {
                __int128 ns128 = (__int128)first + ((__int128)i * 1000000000LL) / 48000LL;
                if (ns128 >= (__int128)LLONG_MIN && ns128 <= (__int128)LLONG_MAX) {
                    fprintf(out, "beep %lld delay %lld n %u\n", (long long)ns128, (long long)t->delay, n);
                    fflush(out);
                }
            }
            *quiet_state = 0;
        } else {
            (*quiet_state)++;
        }
    }
    return 1;
}

#ifndef DESK_BEEP_PROBE_NO_MAIN
static struct pw_main_loop *loop;
static struct pw_stream *st;
static long quiet = 1 << 20;
static float thresh = 0.02f;
static volatile sig_atomic_t stopping = 0;
static int stream_failed = 0;

static void on_process(void *arg) {
    (void)arg;
    struct pw_time t;
    memset(&t, 0, sizeof t);
    int time_rc = pw_stream_get_time_n(st, &t, sizeof t);
    struct pw_buffer *b = pw_stream_dequeue_buffer(st);
    if (!b) return;
    if (b->buffer && b->buffer->n_datas > 0 && b->buffer->datas[0].chunk) {
        struct spa_data *d = &b->buffer->datas[0];
        desk_beep_process_buffer(
            &t,
            time_rc,
            (const uint8_t *)d->data,
            d->maxsize,
            d->chunk->offset,
            d->chunk->size,
            thresh,
            &quiet,
            stdout
        );
    }
    pw_stream_queue_buffer(st, b);
}

static void on_state_changed(void *arg, enum pw_stream_state old, enum pw_stream_state state, const char *error) {
    (void)arg;
    if (state == PW_STREAM_STATE_ERROR) {
        stream_failed = 1;
        fprintf(stderr, "desk-beep-probe: stream error: %s\n", error ? error : "unknown");
        pw_main_loop_quit(loop);
    } else if (old != PW_STREAM_STATE_UNCONNECTED && state == PW_STREAM_STATE_UNCONNECTED) {
        if (!stopping) {
            stream_failed = 1;
            fprintf(stderr, "desk-beep-probe: stream disconnected unexpectedly\n");
        }
        pw_main_loop_quit(loop);
    }
}

static const struct pw_stream_events ev = {
    PW_VERSION_STREAM_EVENTS,
    .state_changed = on_state_changed,
    .process = on_process,
};

static void quit(void *d, int s) {
    (void)d;
    (void)s;
    stopping = 1;
    pw_main_loop_quit(loop);
}

int main(int argc, char **argv) {
    pw_init(&argc, &argv);
    if (argc > 1) thresh = strtof(argv[1], NULL);
    loop = pw_main_loop_new(NULL);
    if (!loop) {
        fprintf(stderr, "desk-beep-probe: pw_main_loop_new failed\n");
        pw_deinit();
        return 1;
    }
    pw_loop_add_signal(pw_main_loop_get_loop(loop), SIGTERM, quit, NULL);
    pw_loop_add_signal(pw_main_loop_get_loop(loop), SIGINT, quit, NULL);

    struct pw_properties *props = pw_properties_new(
        PW_KEY_MEDIA_TYPE, "Audio",
        PW_KEY_MEDIA_CATEGORY, "Capture",
        PW_KEY_STREAM_CAPTURE_SINK, "true",
        PW_KEY_TARGET_OBJECT, "desk-speaker",
        PW_KEY_NODE_LATENCY, "256/48000",
        NULL
    );
    if (!props) {
        fprintf(stderr, "desk-beep-probe: pw_properties_new failed\n");
        pw_main_loop_destroy(loop);
        pw_deinit();
        return 1;
    }

    st = pw_stream_new_simple(
        pw_main_loop_get_loop(loop),
        "desk-beep-probe",
        props,
        &ev,
        NULL
    );
    if (!st) {
        fprintf(stderr, "desk-beep-probe: pw_stream_new_simple failed\n");
        pw_main_loop_destroy(loop);
        pw_deinit();
        return 1;
    }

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
    if (!p[0]) {
        fprintf(stderr, "desk-beep-probe: spa_format_audio_raw_build failed\n");
        pw_stream_destroy(st);
        pw_main_loop_destroy(loop);
        pw_deinit();
        return 1;
    }
    if (pw_stream_connect(
        st,
        PW_DIRECTION_INPUT,
        PW_ID_ANY,
        PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_MAP_BUFFERS | PW_STREAM_FLAG_RT_PROCESS,
        p,
        1
    ) < 0) {
        fprintf(stderr, "desk-beep-probe: pw_stream_connect failed\n");
        pw_stream_destroy(st);
        pw_main_loop_destroy(loop);
        pw_deinit();
        return 1;
    }
    pw_main_loop_run(loop);
    pw_stream_destroy(st);
    pw_main_loop_destroy(loop);
    pw_deinit();
    return stream_failed ? 1 : 0;
}
#endif
