// Linux PipeWire playback backend for short samples (`sample.c`).
#include "sample_internal.h"

#include <pipewire/pipewire.h>
#include <spa/param/audio/format-utils.h>

typedef struct {
    Sample *s;
    struct pw_stream *stream;
} LinuxSample;

static void on_sample_process(void *arg) {
    LinuxSample *ls = arg;
    struct pw_buffer *b = pw_stream_dequeue_buffer(ls->stream);
    if (!b) return;
    struct spa_data *d = &b->buffer->datas[0];
    float *out = d->data;
    if (!out) { pw_stream_queue_buffer(ls->stream, b); return; }
    uint32_t n = d->maxsize / (2 * sizeof(float));
    if (b->requested && b->requested < n) n = (uint32_t)b->requested;
    sample_render(ls->s, out, n);
    d->chunk->offset = 0;
    d->chunk->stride = 2 * sizeof(float);
    d->chunk->size = n * 2 * sizeof(float);
    b->size = n;
    pw_stream_queue_buffer(ls->stream, b);
}

static const struct pw_stream_events SAMPLE_EVENTS = {
    PW_VERSION_STREAM_EVENTS,
    .process = on_sample_process,
};

bool sample_play_device(Sample *s) {
    pw_init(NULL, NULL);
    struct pw_thread_loop *loop = pw_thread_loop_new("zonda-sample", NULL);
    if (!loop) return false;
    s->gain = SAMPLE_FADE;
    LinuxSample ls = { .s = s, .stream = NULL };
    pw_thread_loop_lock(loop);
    bool ok = pw_thread_loop_start(loop) == 0;
    if (ok) {
        struct pw_properties *p = pw_properties_new(PW_KEY_MEDIA_TYPE, "Audio", PW_KEY_MEDIA_CATEGORY, "Playback",
            PW_KEY_MEDIA_ROLE, "Music", PW_KEY_NODE_NAME, "zonda-sample", NULL);
        ls.stream = pw_stream_new_simple(pw_thread_loop_get_loop(loop), "zonda-sample", p, &SAMPLE_EVENTS, &ls);
        uint8_t mem[1024];
        struct spa_pod_builder pb = SPA_POD_BUILDER_INIT(mem, sizeof(mem));
        const struct spa_pod *params[1] = { spa_format_audio_raw_build(&pb, SPA_PARAM_EnumFormat,
            &SPA_AUDIO_INFO_RAW_INIT(.format = SPA_AUDIO_FORMAT_F32, .rate = SOUND_RATE, .channels = 2,
                                     .position = { SPA_AUDIO_CHANNEL_FL, SPA_AUDIO_CHANNEL_FR })) };
        ok = ls.stream && pw_stream_connect(ls.stream, PW_DIRECTION_OUTPUT, PW_ID_ANY,
            PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_MAP_BUFFERS | PW_STREAM_FLAG_RT_PROCESS, params, 1) == 0;
    }
    pw_thread_loop_unlock(loop);
    uint32_t last = 0;
    for (int still = 0; ok;) {
        uint32_t at = atomic_load_explicit(&s->at, memory_order_acquire);
        if (at >= s->count || atomic_load_explicit(&s->faded, memory_order_acquire)) {
            zonda_sleep_ns(SAMPLE_TAIL_NS);
            break;
        }
        still = at == last ? still + 1 : 0;
        last = at;
        // Whoever stops it does not wait for a speaker that takes nothing.
        if (still > (atomic_load(&s->stop) ? 5 : SAMPLE_PATIENCE)) ok = false;
        zonda_sleep_ns(SAMPLE_STEP_NS);
    }
    pw_thread_loop_lock(loop);
    if (ls.stream) pw_stream_destroy(ls.stream);
    pw_thread_loop_unlock(loop);
    pw_thread_loop_stop(loop);
    pw_thread_loop_destroy(loop);
    return ok;
}
