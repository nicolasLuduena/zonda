// Windows WASAPI playback backend for short samples (`sample.c`).
#include "audio_win.h"
#include "sample_internal.h"

bool sample_play_device(Sample *s) {
    s->gain = SAMPLE_FADE;
    ZondaWasapiOut w;
    HRESULT hr = zonda_wasapi_out_open(&w);

    if (SUCCEEDED(hr)) {
        BYTE *buf = NULL;
        hr = IAudioRenderClient_GetBuffer(w.render, w.buffer_frames, &buf);
        if (SUCCEEDED(hr)) {
            sample_render(s, (float *)buf, w.buffer_frames);
            hr = IAudioRenderClient_ReleaseBuffer(w.render, w.buffer_frames, 0);
        }
    }
    if (SUCCEEDED(hr)) {
        hr = IAudioClient_Start(w.client);
        if (SUCCEEDED(hr)) w.started = true;
    }

    bool ok = SUCCEEDED(hr);
    uint32_t last = atomic_load_explicit(&s->at, memory_order_acquire);
    int still = 0;
    while (ok) {
        uint32_t at = atomic_load_explicit(&s->at, memory_order_acquire);
        if (at >= s->count || atomic_load_explicit(&s->faded, memory_order_acquire)) {
            zonda_sleep_ns(SAMPLE_TAIL_NS);
            break;
        }
        DWORD wait = WaitForSingleObject(w.audio_event, 10);
        if (wait == WAIT_FAILED) { ok = false; break; }
        UINT32 padding = 0;
        if (FAILED(IAudioClient_GetCurrentPadding(w.client, &padding))) { ok = false; break; }
        UINT32 avail = w.buffer_frames > padding ? w.buffer_frames - padding : 0;
        if (avail > 0) {
            BYTE *buf = NULL;
            if (FAILED(IAudioRenderClient_GetBuffer(w.render, avail, &buf))) { ok = false; break; }
            sample_render(s, (float *)buf, avail);
            if (FAILED(IAudioRenderClient_ReleaseBuffer(w.render, avail, 0))) { ok = false; break; }
        }
        uint32_t now_at = atomic_load_explicit(&s->at, memory_order_acquire);
        still = now_at == last ? still + 1 : 0;
        last = now_at;
        if (still > (atomic_load(&s->stop) ? 5 : SAMPLE_PATIENCE)) ok = false;
    }

    zonda_wasapi_out_close(&w);
    return ok;
}
