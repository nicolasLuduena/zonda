// Linux PipeWire playback backend for Smart Media hover preview audio (`hover.c`).
#include "hover_internal.h"

#include <stdlib.h>

#include <pipewire/pipewire.h>
#include <spa/param/audio/format-utils.h>

struct HoverAudioDev {
    struct pw_thread_loop *loop;
    struct pw_stream *stream;
    HoverAudioSession *a;
};

static void hover_pw_process(void *arg) {
    HoverAudioDev *dev = arg;
    struct pw_buffer *b = pw_stream_dequeue_buffer(dev->stream);
    if (!b) return;
    struct spa_data *d = &b->buffer->datas[0];
    float *out = d->data;
    if (!out) { pw_stream_queue_buffer(dev->stream, b); return; }
    uint32_t n = d->maxsize / (2 * sizeof(float));
    if (b->requested && b->requested < n) n = (uint32_t)b->requested;
    hover_audio_render(dev->a, out, n);
    d->chunk->offset = 0;
    d->chunk->stride = 2 * sizeof(float);
    d->chunk->size = n * 2 * sizeof(float);
    b->size = n;
    pw_stream_queue_buffer(dev->stream, b);
}

static const struct pw_stream_events HOVER_PW_EVENTS = {
    PW_VERSION_STREAM_EVENTS,
    .process = hover_pw_process,
};

HoverAudioDev *hover_audio_dev_open(HoverAudioSession *a) {
    pw_init(NULL, NULL);
    HoverAudioDev *dev = calloc(1, sizeof(*dev));
    if (!dev) return NULL;
    dev->a = a;
    dev->loop = pw_thread_loop_new("zonda-hover-audio", NULL);
    if (!dev->loop) {
        free(dev);
        return NULL;
    }

    pw_thread_loop_lock(dev->loop);
    bool ok = pw_thread_loop_start(dev->loop) == 0;
    if (ok) {
        struct pw_properties *p = pw_properties_new(
            PW_KEY_MEDIA_TYPE, "Audio",
            PW_KEY_MEDIA_CATEGORY, "Playback",
            PW_KEY_MEDIA_ROLE, "Music",
            PW_KEY_NODE_NAME, "zonda-hover-audio", NULL);
        dev->stream = pw_stream_new_simple(
            pw_thread_loop_get_loop(dev->loop), "zonda-hover-audio", p, &HOVER_PW_EVENTS, dev);
        uint8_t mem[1024];
        struct spa_pod_builder pb = SPA_POD_BUILDER_INIT(mem, sizeof(mem));
        const struct spa_pod *params[1] = { spa_format_audio_raw_build(&pb, SPA_PARAM_EnumFormat,
            &SPA_AUDIO_INFO_RAW_INIT(.format = SPA_AUDIO_FORMAT_F32, .rate = SOUND_RATE, .channels = 2,
                                     .position = { SPA_AUDIO_CHANNEL_FL, SPA_AUDIO_CHANNEL_FR })) };
        ok = dev->stream && pw_stream_connect(dev->stream, PW_DIRECTION_OUTPUT, PW_ID_ANY,
            PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_MAP_BUFFERS | PW_STREAM_FLAG_RT_PROCESS, params, 1) == 0;
    }
    pw_thread_loop_unlock(dev->loop);

    if (!ok) {
        hover_audio_dev_close(dev, a, false);
        return NULL;
    }
    return dev;
}

void hover_audio_dev_close(HoverAudioDev *dev, HoverAudioSession *a, bool wait_fade) {
    if (!dev) return;
    if (wait_fade && a) {
        for (int tries = 0; tries < 8 && !atomic_load_explicit(&a->faded, memory_order_acquire); tries++) {
            zonda_sleep_ns(HOVER_AUDIO_STEP_NS);
        }
    }
    if (dev->loop) {
        pw_thread_loop_lock(dev->loop);
        if (dev->stream) {
            pw_stream_destroy(dev->stream);
            dev->stream = NULL;
        }
        pw_thread_loop_unlock(dev->loop);
        pw_thread_loop_stop(dev->loop);
        pw_thread_loop_destroy(dev->loop);
    }
    free(dev);
}
