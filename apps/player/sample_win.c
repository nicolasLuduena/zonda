// Windows WASAPI playback backend for short samples (`sample.c`).
#ifndef COBJMACROS
#define COBJMACROS
#endif
#include "sample_internal.h"

#include <objbase.h>
#include <mmreg.h>
#include <mmdeviceapi.h>
#include <audioclient.h>
#include <string.h>

#ifndef AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
#define AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM 0x80000000U
#endif
#ifndef AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY
#define AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY 0x08000000U
#endif

static const CLSID ZONDA_SAMPLE_CLSID_MMDeviceEnumerator = {
    0xBCDE0395, 0xE52F, 0x467C, { 0x8E, 0x3D, 0xC4, 0x57, 0x92, 0x91, 0x69, 0x2E }
};
static const IID ZONDA_SAMPLE_IID_IMMDeviceEnumerator = {
    0xA95664D2, 0x9614, 0x4F35, { 0xA7, 0x46, 0xDE, 0x8D, 0xB6, 0x36, 0x17, 0xE6 }
};
static const IID ZONDA_SAMPLE_IID_IAudioClient = {
    0x1CB9AD4C, 0xDBFA, 0x4C32, { 0xB1, 0x78, 0xC2, 0xF5, 0x68, 0xA7, 0x03, 0xB2 }
};
static const IID ZONDA_SAMPLE_IID_IAudioRenderClient = {
    0xF294ACFC, 0x3146, 0x4483, { 0xA7, 0xBF, 0xAD, 0xDC, 0xA7, 0xC2, 0x60, 0xE2 }
};
static const GUID ZONDA_SAMPLE_SUBTYPE_IEEE_FLOAT = {
    0x00000003, 0x0000, 0x0010, { 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71 }
};

bool sample_play_device(Sample *s) {
    s->gain = SAMPLE_FADE;
    HRESULT com_hr = CoInitializeEx(NULL, COINIT_MULTITHREADED);
    bool com_init = SUCCEEDED(com_hr);

    IMMDeviceEnumerator *enumerator = NULL;
    IMMDevice *device = NULL;
    IAudioClient *client = NULL;
    IAudioRenderClient *render = NULL;
    HANDLE audio_event = NULL;
    bool started = false;

    HRESULT hr = com_init ? S_OK : com_hr;
    if (SUCCEEDED(hr)) {
        hr = CoCreateInstance(
            &ZONDA_SAMPLE_CLSID_MMDeviceEnumerator, NULL, CLSCTX_ALL,
            &ZONDA_SAMPLE_IID_IMMDeviceEnumerator, (void **)&enumerator);
    }
    if (SUCCEEDED(hr)) {
        hr = IMMDeviceEnumerator_GetDefaultAudioEndpoint(enumerator, eRender, eConsole, &device);
    }
    if (SUCCEEDED(hr)) {
        hr = IMMDevice_Activate(device, &ZONDA_SAMPLE_IID_IAudioClient, CLSCTX_ALL, NULL, (void **)&client);
    }

    WAVEFORMATEXTENSIBLE wfx;
    memset(&wfx, 0, sizeof(wfx));
    wfx.Format.wFormatTag = WAVE_FORMAT_EXTENSIBLE;
    wfx.Format.nChannels = 2;
    wfx.Format.nSamplesPerSec = SOUND_RATE;
    wfx.Format.wBitsPerSample = 32;
    wfx.Format.nBlockAlign = (WORD)(2 * sizeof(float));
    wfx.Format.nAvgBytesPerSec = SOUND_RATE * 2 * sizeof(float);
    wfx.Format.cbSize = sizeof(WAVEFORMATEXTENSIBLE) - sizeof(WAVEFORMATEX);
    wfx.Samples.wValidBitsPerSample = 32;
    wfx.dwChannelMask = 0x1u | 0x2u;
    wfx.SubFormat = ZONDA_SAMPLE_SUBTYPE_IEEE_FLOAT;

    DWORD flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK |
        AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM |
        AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
    if (SUCCEEDED(hr)) {
        hr = IAudioClient_Initialize(client, AUDCLNT_SHAREMODE_SHARED, flags, 0, 0, &wfx.Format, NULL);
    }

    UINT32 buffer_frames = 0;
    if (SUCCEEDED(hr)) hr = IAudioClient_GetBufferSize(client, &buffer_frames);
    if (SUCCEEDED(hr) && buffer_frames == 0) hr = E_FAIL;

    if (SUCCEEDED(hr)) {
        audio_event = CreateEventW(NULL, FALSE, FALSE, NULL);
        if (!audio_event) hr = E_OUTOFMEMORY;
    }
    if (SUCCEEDED(hr)) hr = IAudioClient_SetEventHandle(client, audio_event);
    if (SUCCEEDED(hr)) {
        hr = IAudioClient_GetService(client, &ZONDA_SAMPLE_IID_IAudioRenderClient, (void **)&render);
    }

    if (SUCCEEDED(hr)) {
        BYTE *buf = NULL;
        hr = IAudioRenderClient_GetBuffer(render, buffer_frames, &buf);
        if (SUCCEEDED(hr)) {
            sample_render(s, (float *)buf, buffer_frames);
            hr = IAudioRenderClient_ReleaseBuffer(render, buffer_frames, 0);
        }
    }
    if (SUCCEEDED(hr)) {
        hr = IAudioClient_Start(client);
        if (SUCCEEDED(hr)) started = true;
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
        DWORD wait = WaitForSingleObject(audio_event, 10);
        if (wait == WAIT_FAILED) { ok = false; break; }
        UINT32 padding = 0;
        if (FAILED(IAudioClient_GetCurrentPadding(client, &padding))) { ok = false; break; }
        UINT32 avail = buffer_frames > padding ? buffer_frames - padding : 0;
        if (avail > 0) {
            BYTE *buf = NULL;
            if (FAILED(IAudioRenderClient_GetBuffer(render, avail, &buf))) { ok = false; break; }
            sample_render(s, (float *)buf, avail);
            if (FAILED(IAudioRenderClient_ReleaseBuffer(render, avail, 0))) { ok = false; break; }
        }
        uint32_t now_at = atomic_load_explicit(&s->at, memory_order_acquire);
        still = now_at == last ? still + 1 : 0;
        last = now_at;
        if (still > (atomic_load(&s->stop) ? 5 : SAMPLE_PATIENCE)) ok = false;
    }

    if (started && client) IAudioClient_Stop(client);
    if (render) IAudioRenderClient_Release(render);
    if (client) IAudioClient_Release(client);
    if (device) IMMDevice_Release(device);
    if (enumerator) IMMDeviceEnumerator_Release(enumerator);
    if (audio_event) CloseHandle(audio_event);
    if (com_init) CoUninitialize();
    return ok;
}
