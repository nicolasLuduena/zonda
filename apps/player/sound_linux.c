// The Linux PipeWire backend of the player: feeds `sound_ring_render` from the realtime callback
// with PipeWire's presentation timestamp, and tracks the connected output's name on the loop thread.
#include "sound_ring.h"

#include <stdio.h>
#include <string.h>

#include <pipewire/pipewire.h>
#include <spa/param/audio/format-utils.h>

#define OUTPUTS 64u // the outputs that are remembered. Further ones have no name
#define FEEDS 16u   // the links from the stream that are

typedef struct { uint32_t id; char name[SOUND_NAME_BYTES]; } Output;
typedef struct { uint32_t link, output; } Feed;

static struct {
    struct pw_thread_loop *loop;
    struct pw_stream *stream;
    // Where the sound goes, from the server's list of what there is. Only the loop's own thread has these.
    // It is not the callback's, so it may take its time.
    struct pw_registry *registry;
    struct spa_hook registry_hook, registry_gone_hook;
    Output outputs[OUTPUTS];
    Feed feeds[FEEDS];
} PW;

// When the next sample handed to the stream reaches the speaker.
static uint64_t next_sample_ns(void) {
    struct pw_time t;
    uint64_t now = zonda_mono_ns();
    if (pw_stream_get_time_n(PW.stream, &t, sizeof(t)) < 0 || t.rate.denom == 0 || t.now == 0) return now;
    __int128 ns = (__int128)t.now + ((__int128)t.delay * 1000000000LL * t.rate.num) / t.rate.denom +
        ((__int128)(t.queued + t.buffered) * 1000000000LL) / SOUND_RATE;
    return ns > 0 ? (uint64_t)ns : 0;
}

static void on_process(void *arg) {
    (void)arg;
    uint64_t due_ns = next_sample_ns();
    struct pw_buffer *b = pw_stream_dequeue_buffer(PW.stream);
    if (!b) return;
    struct spa_data *d = &b->buffer->datas[0];
    float *out = d->data;
    if (!out) { pw_stream_queue_buffer(PW.stream, b); return; }
    uint32_t n = d->maxsize / (2 * sizeof(float));
    if (b->requested && b->requested < n) n = (uint32_t)b->requested;

    sound_ring_render(out, n, due_ns);

    d->chunk->offset = 0;
    d->chunk->stride = 2 * sizeof(float);
    d->chunk->size = n * 2 * sizeof(float);
    b->size = n;
    pw_stream_queue_buffer(PW.stream, b);
}

static const struct pw_stream_events EVENTS = { PW_VERSION_STREAM_EVENTS, .process = on_process };

// Tells the UI thread what the stream is connected to: the first output that a link of it leads to, or nothing.
static void tell_output(void) {
    const char *found = NULL;
    for (uint32_t f = 0; f < FEEDS && !found; f++) {
        if (!PW.feeds[f].link) continue;
        for (uint32_t i = 0; i < OUTPUTS; i++) {
            if (PW.outputs[i].id != PW.feeds[f].output) continue;
            found = PW.outputs[i].name;
            break;
        }
    }
    sound_ring_set_output_name(found);
}

static void on_global(void *arg, uint32_t id, uint32_t permissions, const char *type, uint32_t version, const struct spa_dict *props) {
    (void)arg, (void)permissions, (void)version;
    if (!props || !id) return;
    if (strcmp(type, PW_TYPE_INTERFACE_Node) == 0) {
        const char *class = spa_dict_lookup(props, PW_KEY_MEDIA_CLASS);
        if (!class || strncmp(class, "Audio/", 6) != 0) return;
        const char *name = spa_dict_lookup(props, PW_KEY_NODE_DESCRIPTION);
        if (!name) name = spa_dict_lookup(props, PW_KEY_NODE_NAME);
        for (uint32_t i = 0; name && i < OUTPUTS; i++) {
            if (PW.outputs[i].id) continue;
            PW.outputs[i].id = id;
            snprintf(PW.outputs[i].name, SOUND_NAME_BYTES, "%s", name);
            break;
        }
    } else if (strcmp(type, PW_TYPE_INTERFACE_Link) == 0) {
        uint32_t from = 0, to = 0, own = PW.stream ? pw_stream_get_node_id(PW.stream) : SPA_ID_INVALID;
        if (!spa_atou32(spa_dict_lookup(props, PW_KEY_LINK_OUTPUT_NODE), &from, 10) || from != own) return;
        if (!spa_atou32(spa_dict_lookup(props, PW_KEY_LINK_INPUT_NODE), &to, 10)) return;
        for (uint32_t i = 0; i < FEEDS; i++) {
            if (PW.feeds[i].link) continue;
            PW.feeds[i] = (Feed){ id, to };
            break;
        }
    } else return;
    tell_output();
}

static void on_global_gone(void *arg, uint32_t id) {
    (void)arg;
    bool any = false;
    for (uint32_t i = 0; i < OUTPUTS; i++) if (id && PW.outputs[i].id == id) { PW.outputs[i].id = 0; any = true; }
    for (uint32_t i = 0; i < FEEDS; i++) if (id && PW.feeds[i].link == id) { PW.feeds[i].link = 0; any = true; }
    if (any) tell_output();
}

static const struct pw_registry_events REGISTRY = { PW_VERSION_REGISTRY_EVENTS, .global = on_global, .global_remove = on_global_gone };

// The list goes with the connection to the server, or when the stream is closed.
static void on_registry_gone(void *arg) {
    (void)arg;
    spa_hook_remove(&PW.registry_hook);
    spa_hook_remove(&PW.registry_gone_hook);
    PW.registry = NULL;
    // Whoever was on the list may be gone too, and nobody would say so any more.
    memset(PW.outputs, 0, sizeof(PW.outputs));
    memset(PW.feeds, 0, sizeof(PW.feeds));
    tell_output();
}

static const struct pw_proxy_events REGISTRY_GONE = { PW_VERSION_PROXY_EVENTS, .destroy = on_registry_gone };

void player_sound_close(void) {
    if (PW.loop) {
        pw_thread_loop_lock(PW.loop);
        if (PW.registry) pw_proxy_destroy((struct pw_proxy *)PW.registry);
        if (PW.stream) pw_stream_destroy(PW.stream);
        pw_thread_loop_unlock(PW.loop);
        pw_thread_loop_stop(PW.loop);
        pw_thread_loop_destroy(PW.loop);
    }
    memset(&PW, 0, sizeof(PW));
    sound_ring_clear();
}

// Opens a stereo stream on the default output. 0: there is no sound server.
uint64_t player_sound_open(uint64_t mute) {
    pw_init(NULL, NULL);
    sound_ring_reset(mute != 0);
    PW.loop = pw_thread_loop_new("zonda-sound", NULL);
    if (!PW.loop) { sound_ring_clear(); return 0; }
    pw_thread_loop_lock(PW.loop);
    bool ok = pw_thread_loop_start(PW.loop) == 0;
    if (ok) {
        struct pw_properties *p = pw_properties_new(PW_KEY_MEDIA_TYPE, "Audio", PW_KEY_MEDIA_CATEGORY, "Playback",
            PW_KEY_MEDIA_ROLE, "Movie", PW_KEY_NODE_NAME, "zonda", PW_KEY_NODE_LATENCY, "512/48000", NULL);
        PW.stream = pw_stream_new_simple(pw_thread_loop_get_loop(PW.loop), "zonda", p, &EVENTS, NULL);
        uint8_t mem[1024];
        struct spa_pod_builder pb = SPA_POD_BUILDER_INIT(mem, sizeof(mem));
        const struct spa_pod *params[1] = { spa_format_audio_raw_build(&pb, SPA_PARAM_EnumFormat,
            &SPA_AUDIO_INFO_RAW_INIT(.format = SPA_AUDIO_FORMAT_F32, .rate = SOUND_RATE, .channels = 2,
                                     .position = { SPA_AUDIO_CHANNEL_FL, SPA_AUDIO_CHANNEL_FR })) };
        ok = PW.stream && pw_stream_connect(PW.stream, PW_DIRECTION_OUTPUT, PW_ID_ANY,
            PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_MAP_BUFFERS | PW_STREAM_FLAG_RT_PROCESS, params, 1) == 0;
        // Without the list there is still sound, only without the name of what plays it.
        struct pw_core *core = ok ? pw_stream_get_core(PW.stream) : NULL;
        PW.registry = core ? pw_core_get_registry(core, PW_VERSION_REGISTRY, 0) : NULL;
        if (PW.registry) {
            pw_registry_add_listener(PW.registry, &PW.registry_hook, &REGISTRY, NULL);
            pw_proxy_add_listener((struct pw_proxy *)PW.registry, &PW.registry_gone_hook, &REGISTRY_GONE, NULL);
        }
    }
    pw_thread_loop_unlock(PW.loop);
    if (!ok) { fprintf(stderr, "player: no sound output, playing silent\n"); player_sound_close(); }
    return ok;
}
