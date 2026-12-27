// Listens to a speaker's PipeWire monitor and names the moments, on the monotonic clock, at which each
// sound starts ("beep NS") and at which it ended ("quiet NS", said after quiet_thresh silent samples).
// "lost NS MS": from NS on the speaker played nothing for MS, because a process of the sound server or
// its clients got no processor in time.
//
// Usage:
//   beep-probe [QUIET_SAMPLES] [--quiet-samples N] [--thresh F] [--target NAME]
//              [--latency NUM/DEN] [--name STREAM_NAME] [--beeps-only]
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

struct BeepProbeState {
    long quiet_thresh;
    long quiet;
    float thresh;
    long long ended;
    long long expect;
    int emit_quiet;
    int emit_lost;
};

static int beep_probe_compute_first_ns(const struct pw_time *t, unsigned n, long long *out_first) {
    if (!t || !out_first || t->rate.denom <= 0) return 0;
    // A monitor hands over the cycle before this one: subtract one buffer plus reported delay.
    __int128 delay_ns = ((__int128)t->delay * 1000000000LL * t->rate.num) / t->rate.denom;
    __int128 first128 = (__int128)t->now - (__int128)n * 1000000000LL / 48000LL - delay_ns;
    if (first128 < (__int128)LLONG_MIN || first128 > (__int128)LLONG_MAX) return 0;
    *out_first = (long long)first128;
    return 1;
}

static int beep_probe_process_buffer(const struct pw_time *t, int time_rc,
                                     const uint8_t *buf_data, uint32_t maxsize,
                                     uint32_t offset, uint32_t size,
                                     struct BeepProbeState *st, FILE *out) {
    if (!st) return 0;
    if (time_rc != 0 || !t || t->rate.denom <= 0 || !buf_data || !out || offset > maxsize) {
        st->expect = 0;
        return 0;
    }
    uint32_t avail = maxsize - offset;
    uint32_t bytes = size <= avail ? size : avail;
    unsigned n = bytes / (unsigned)sizeof(float);
    long long first = 0;
    if (!beep_probe_compute_first_ns(t, n, &first)) {
        st->expect = 0;
        return 0;
    }
    if (st->emit_lost && st->expect && first - st->expect > 1000000) {
        fprintf(out, "lost %lld %.1f\n", st->expect, (first - st->expect) / 1e6);
    }
    __int128 exp128 = (__int128)first + ((__int128)n * 1000000000LL) / 48000LL;
    st->expect = (exp128 >= (__int128)LLONG_MIN && exp128 <= (__int128)LLONG_MAX) ? (long long)exp128 : 0;

    const uint8_t *base = buf_data + offset;
    for (unsigned i = 0; i < n; i++) {
        float sample = 0.0f;
        memcpy(&sample, base + (size_t)i * sizeof(float), sizeof(float));
        __int128 ns128 = (__int128)first + ((__int128)i * 1000000000LL) / 48000LL;
        int valid_ns = (ns128 >= (__int128)LLONG_MIN && ns128 <= (__int128)LLONG_MAX);
        if (fabsf(sample) > st->thresh) {
            if (valid_ns) {
                long long at = (long long)ns128;
                if (st->quiet > st->quiet_thresh) {
                    fprintf(out, "beep %lld\n", at);
                }
                __int128 end128 = ns128 + 1000000000LL / 48000LL;
                if (end128 >= (__int128)LLONG_MIN && end128 <= (__int128)LLONG_MAX) {
                    st->ended = (long long)end128;
                }
            }
            st->quiet = 0;
        } else {
            if (++st->quiet == st->quiet_thresh && st->emit_quiet) {
                fprintf(out, "quiet %lld\n", st->ended);
            }
        }
    }
    fflush(out);
    return 1;
}

#ifndef BEEP_PROBE_NO_MAIN
static struct pw_main_loop *loop;
static struct pw_stream *st_stream;
static struct BeepProbeState probe_state = {
    .quiet_thresh = 4800,
    .quiet = 1 << 20,
    .thresh = 0.02f,
    .ended = 0,
    .expect = 0,
    .emit_quiet = 1,
    .emit_lost = 1,
};
static const char *prog_name = "beep-probe";
static volatile sig_atomic_t stopping = 0;
static int stream_failed = 0;

static void on_process(void *arg) {
    (void)arg;
    struct pw_time t;
    memset(&t, 0, sizeof t);
    int time_rc = pw_stream_get_time_n(st_stream, &t, sizeof t);
    struct pw_buffer *b = pw_stream_dequeue_buffer(st_stream);
    if (!b) return;
    if (b->buffer && b->buffer->n_datas > 0 && b->buffer->datas[0].chunk) {
        struct spa_data *d = &b->buffer->datas[0];
        beep_probe_process_buffer(
            &t,
            time_rc,
            (const uint8_t *)d->data,
            d->maxsize,
            d->chunk->offset,
            d->chunk->size,
            &probe_state,
            stdout
        );
    } else {
        probe_state.expect = 0;
    }
    pw_stream_queue_buffer(st_stream, b);
}

static void on_state_changed(void *arg, enum pw_stream_state old, enum pw_stream_state state, const char *error) {
    (void)arg;
    if (state == PW_STREAM_STATE_ERROR) {
        stream_failed = 1;
        fprintf(stderr, "%s: stream error: %s\n", prog_name, error ? error : "unknown");
        pw_main_loop_quit(loop);
    } else if (old != PW_STREAM_STATE_UNCONNECTED && state == PW_STREAM_STATE_UNCONNECTED) {
        if (!stopping) {
            stream_failed = 1;
            fprintf(stderr, "%s: stream disconnected unexpectedly\n", prog_name);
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
    const char *target = NULL;
    const char *latency = "512/48000";
    const char *stream_name = "syncprobe";

    for (int i = 1; i < argc; i++) {
        if (strcmp(argv[i], "--target") == 0 && i + 1 < argc) {
            target = argv[++i];
        } else if (strcmp(argv[i], "--latency") == 0 && i + 1 < argc) {
            latency = argv[++i];
        } else if (strcmp(argv[i], "--thresh") == 0 && i + 1 < argc) {
            probe_state.thresh = strtof(argv[++i], NULL);
        } else if (strcmp(argv[i], "--quiet-samples") == 0 && i + 1 < argc) {
            long v = strtol(argv[++i], NULL, 10);
            if (v >= 48 && v <= 480000) probe_state.quiet_thresh = v;
        } else if (strcmp(argv[i], "--name") == 0 && i + 1 < argc) {
            stream_name = argv[++i];
            prog_name = stream_name;
        } else if (strcmp(argv[i], "--beeps-only") == 0) {
            probe_state.emit_quiet = 0;
            probe_state.emit_lost = 0;
        } else if (argv[i][0] != '-') {
            long v = strtol(argv[i], NULL, 10);
            if (v >= 48 && v <= 480000) probe_state.quiet_thresh = v;
        }
    }

    pw_init(&argc, &argv);
    loop = pw_main_loop_new(NULL);
    if (!loop) {
        fprintf(stderr, "%s: pw_main_loop_new failed\n", prog_name);
        pw_deinit();
        return 1;
    }
    pw_loop_add_signal(pw_main_loop_get_loop(loop), SIGTERM, quit, NULL);
    pw_loop_add_signal(pw_main_loop_get_loop(loop), SIGINT, quit, NULL);

    struct pw_properties *props = pw_properties_new(
        PW_KEY_MEDIA_TYPE, "Audio",
        PW_KEY_MEDIA_CATEGORY, "Capture",
        PW_KEY_STREAM_CAPTURE_SINK, "true",
        PW_KEY_NODE_LATENCY, latency,
        NULL
    );
    if (!props) {
        fprintf(stderr, "%s: pw_properties_new failed\n", prog_name);
        pw_main_loop_destroy(loop);
        pw_deinit();
        return 1;
    }
    if (target && *target) {
        pw_properties_set(props, PW_KEY_TARGET_OBJECT, target);
    }

    st_stream = pw_stream_new_simple(
        pw_main_loop_get_loop(loop),
        stream_name,
        props,
        &ev,
        NULL
    );
    if (!st_stream) {
        fprintf(stderr, "%s: pw_stream_new_simple failed\n", prog_name);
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
        fprintf(stderr, "%s: spa_format_audio_raw_build failed\n", prog_name);
        pw_stream_destroy(st_stream);
        pw_main_loop_destroy(loop);
        pw_deinit();
        return 1;
    }
    if (pw_stream_connect(
        st_stream,
        PW_DIRECTION_INPUT,
        PW_ID_ANY,
        PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_MAP_BUFFERS | PW_STREAM_FLAG_RT_PROCESS,
        p,
        1
    ) < 0) {
        fprintf(stderr, "%s: pw_stream_connect failed\n", prog_name);
        pw_stream_destroy(st_stream);
        pw_main_loop_destroy(loop);
        pw_deinit();
        return 1;
    }
    pw_main_loop_run(loop);
    pw_stream_destroy(st_stream);
    pw_main_loop_destroy(loop);
    pw_deinit();
    return stream_failed ? 1 : 0;
}
#endif
