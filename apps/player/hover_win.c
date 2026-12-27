// Windows WASAPI playback backend for Smart Media hover preview audio (`hover.c`).
#ifndef COBJMACROS
#define COBJMACROS
#endif
#include "hover_internal.h"

#include <objbase.h>
#include <mmreg.h>
#include <mmdeviceapi.h>
#include <audioclient.h>
#include <process.h>
#include <stdlib.h>
#include <string.h>

#ifndef AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
#define AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM 0x80000000U
#endif
#ifndef AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY
#define AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY 0x08000000U
#endif

static const CLSID ZONDA_HOVER_CLSID_MMDeviceEnumerator = {
    0xBCDE0395, 0xE52F, 0x467C, { 0x8E, 0x3D, 0xC4, 0x57, 0x92, 0x91, 0x69, 0x2E }
};
static const IID ZONDA_HOVER_IID_IMMDeviceEnumerator = {
    0xA95664D2, 0x9614, 0x4F35, { 0xA7, 0x46, 0xDE, 0x8D, 0xB6, 0x36, 0x17, 0xE6 }
};
static const IID ZONDA_HOVER_IID_IAudioClient = {
    0x1CB9AD4C, 0xDBFA, 0x4C32, { 0xB1, 0x78, 0xC2, 0xF5, 0x68, 0xA7, 0x03, 0xB2 }
};
static const IID ZONDA_HOVER_IID_IAudioRenderClient = {
    0xF294ACFC, 0x3146, 0x4483, { 0xA7, 0xBF, 0xAD, 0xDC, 0xA7, 0xC2, 0x60, 0xE2 }
};
static const GUID ZONDA_HOVER_SUBTYPE_IEEE_FLOAT = {
    0x00000003, 0x0000, 0x0010, { 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71 }
};

struct HoverAudioDev {
    HANDLE thread;
    HANDLE stop_event;
    HANDLE ready_event;
    bool init_ok;
    HoverAudioSession *a;
};

static unsigned __stdcall hover_wasapi_main(void *arg) {
    HoverAudioDev *dev = (HoverAudioDev *)arg;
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
            &ZONDA_HOVER_CLSID_MMDeviceEnumerator, NULL, CLSCTX_ALL,
            &ZONDA_HOVER_IID_IMMDeviceEnumerator, (void **)&enumerator);
    }
    if (SUCCEEDED(hr)) {
        hr = IMMDeviceEnumerator_GetDefaultAudioEndpoint(enumerator, eRender, eConsole, &device);
    }
    if (SUCCEEDED(hr)) {
        hr = IMMDevice_Activate(device, &ZONDA_HOVER_IID_IAudioClient, CLSCTX_ALL, NULL, (void **)&client);
    }

    WAVEFORMATEXTENSIBLE wfx;
    memset(&wfx, 0, sizeof(wfx));
    wfx.Format.wFormatTag = WAVE_FORMAT_EXTENSIBLE;
    wfx.Format.nChannels = 2;
    wfx.Format.nSamplesPerSec = SOUND_RATE;
    wfx.Format.nBitsPerSample = 32;
    wfx.Format.nBlockAlign = (WORD)(2 * sizeof(float));
    wfx.Format.nAvgBytesPerSec = SOUND_RATE * 2 * sizeof(float);
    wfx.Format.cbSize = sizeof(WAVEFORMATEXTENSIBLE) - sizeof(WAVEFORMATEX);
    wfx.Samples.wValidBitsPerSample = 32;
    wfx.dwChannelMask = 0x1u | 0x2u;
    wfx.SubFormat = ZONDA_HOVER_SUBTYPE_IEEE_FLOAT;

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
        hr = IAudioClient_GetService(client, &ZONDA_HOVER_IID_IAudioRenderClient, (void **)&render);
    }
    if (SUCCEEDED(hr)) {
        BYTE *buf = NULL;
        hr = IAudioRenderClient_GetBuffer(render, buffer_frames, &buf);
        if (SUCCEEDED(hr)) {
            hover_audio_render(dev->a, (float *)buf, buffer_frames);
            hr = IAudioRenderClient_ReleaseBuffer(render, buffer_frames, 0);
        }
    }
    if (SUCCEEDED(hr)) {
        hr = IAudioClient_Start(client);
        if (SUCCEEDED(hr)) started = true;
    }

    dev->init_ok = SUCCEEDED(hr);
    SetEvent(dev->ready_event);

    if (dev->init_ok) {
        HANDLE waits[2] = { dev->stop_event, audio_event };
        for (;;) {
            DWORD w = WaitForMultipleObjects(2, waits, FALSE, 20);
            if (w == WAIT_OBJECT_0 || w == WAIT_FAILED) break;
            UINT32 padding = 0;
            if (FAILED(IAudioClient_GetCurrentPadding(client, &padding))) break;
            UINT32 avail = buffer_frames > padding ? buffer_frames - padding : 0;
            if (avail > 0) {
                BYTE *buf = NULL;
                if (FAILED(IAudioRenderClient_GetBuffer(render, avail, &buf))) break;
                hover_audio_render(dev->a, (float *)buf, avail);
                if (FAILED(IAudioRenderClient_ReleaseBuffer(render, avail, 0))) break;
            }
        }
    }

    if (started && client) IAudioClient_Stop(client);
    if (render) IAudioRenderClient_Release(render);
    if (client) IAudioClient_Release(client);
    if (device) IMMDevice_Release(device);
    if (enumerator) IMMDeviceEnumerator_Release(enumerator);
    if (audio_event) CloseHandle(audio_event);
    if (com_init) CoUninitialize();
    return 0;
}

HoverAudioDev *hover_audio_dev_open(HoverAudioSession *a) {
    HoverAudioDev *dev = calloc(1, sizeof(*dev));
    if (!dev) return NULL;
    dev->a = a;
    dev->stop_event = CreateEventW(NULL, TRUE, FALSE, NULL);
    dev->ready_event = CreateEventW(NULL, TRUE, FALSE, NULL);
    if (!dev->stop_event || !dev->ready_event) {
        hover_audio_dev_close(dev, a, false);
        return NULL;
    }
    uintptr_t h = _beginthreadex(NULL, 0, hover_wasapi_main, dev, 0, NULL);
    if (h == 0) {
        hover_audio_dev_close(dev, a, false);
        return NULL;
    }
    dev->thread = (HANDLE)h;
    WaitForSingleObject(dev->ready_event, INFINITE);
    if (!dev->init_ok) {
        hover_audio_dev_close(dev, a, false);
        return NULL;
    }
    return dev;
}

void hover_audio_dev_close(HoverAudioDev *dev, HoverAudioSession *a, bool wait_fade) {
    if (!dev) return;
    if (wait_fade && a && dev->init_ok) {
        for (int tries = 0; tries < 8 && !atomic_load_explicit(&a->faded, memory_order_acquire); tries++) {
            zonda_sleep_ns(HOVER_AUDIO_STEP_NS);
        }
    }
    if (dev->stop_event) SetEvent(dev->stop_event);
    if (dev->thread) {
        WaitForSingleObject(dev->thread, INFINITE);
        CloseHandle(dev->thread);
    }
    if (dev->stop_event) CloseHandle(dev->stop_event);
    if (dev->ready_event) CloseHandle(dev->ready_event);
    free(dev);
}
