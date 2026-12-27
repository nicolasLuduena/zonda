// Shared Windows WASAPI GUIDs and event-driven shared-mode 48 kHz Float32 stereo output setup
// used by `sound_win.c` and `sample_win.c`.
#pragma once
#ifndef COBJMACROS
#define COBJMACROS
#endif
#include "media.h"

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

// Explicit local GUID definitions avoid import-library gaps across Windows SDKs.
static const CLSID ZONDA_CLSID_MMDeviceEnumerator = {
    0xBCDE0395, 0xE52F, 0x467C, { 0x8E, 0x3D, 0xC4, 0x57, 0x92, 0x91, 0x69, 0x2E }
};
static const IID ZONDA_IID_IMMDeviceEnumerator = {
    0xA95664D2, 0x9614, 0x4F35, { 0xA7, 0x46, 0xDE, 0x8D, 0xB6, 0x36, 0x17, 0xE6 }
};
static const IID ZONDA_IID_IAudioClient = {
    0x1CB9AD4C, 0xDBFA, 0x4C32, { 0xB1, 0x78, 0xC2, 0xF5, 0x68, 0xA7, 0x03, 0xB2 }
};
static const IID ZONDA_IID_IAudioRenderClient = {
    0xF294ACFC, 0x3146, 0x4483, { 0xA7, 0xBF, 0xAD, 0xDC, 0xA7, 0xC2, 0x60, 0xE2 }
};
static const GUID ZONDA_KSDATAFORMAT_SUBTYPE_IEEE_FLOAT = {
    0x00000003, 0x0000, 0x0010, { 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71 }
};

typedef struct {
    bool com_init;
    IMMDeviceEnumerator *enumerator;
    IMMDevice *device;
    IAudioClient *client;
    IAudioRenderClient *render;
    HANDLE audio_event;
    UINT32 buffer_frames;
    bool started;
} ZondaWasapiOut;

static inline void zonda_wasapi_out_close(ZondaWasapiOut *w) {
    if (w->started && w->client) IAudioClient_Stop(w->client);
    if (w->render) IAudioRenderClient_Release(w->render);
    if (w->client) IAudioClient_Release(w->client);
    if (w->device) IMMDevice_Release(w->device);
    if (w->enumerator) IMMDeviceEnumerator_Release(w->enumerator);
    if (w->audio_event) CloseHandle(w->audio_event);
    if (w->com_init) CoUninitialize();
    memset(w, 0, sizeof(*w));
}

static inline HRESULT zonda_wasapi_out_open(ZondaWasapiOut *w) {
    memset(w, 0, sizeof(*w));
    HRESULT com_hr = CoInitializeEx(NULL, COINIT_MULTITHREADED);
    w->com_init = SUCCEEDED(com_hr);
    HRESULT hr = w->com_init ? S_OK : com_hr;

    if (SUCCEEDED(hr)) {
        hr = CoCreateInstance(
            &ZONDA_CLSID_MMDeviceEnumerator, NULL, CLSCTX_ALL,
            &ZONDA_IID_IMMDeviceEnumerator, (void **)&w->enumerator);
    }
    if (SUCCEEDED(hr)) {
        hr = IMMDeviceEnumerator_GetDefaultAudioEndpoint(w->enumerator, eRender, eConsole, &w->device);
    }
    if (SUCCEEDED(hr)) {
        hr = IMMDevice_Activate(w->device, &ZONDA_IID_IAudioClient, CLSCTX_ALL, NULL, (void **)&w->client);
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
    wfx.dwChannelMask = 0x1u | 0x2u; // SPEAKER_FRONT_LEFT | SPEAKER_FRONT_RIGHT
    wfx.SubFormat = ZONDA_KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;

    DWORD flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK |
        AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM |
        AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
    if (SUCCEEDED(hr)) {
        hr = IAudioClient_Initialize(
            w->client, AUDCLNT_SHAREMODE_SHARED, flags, 0, 0, &wfx.Format, NULL);
    }
    if (SUCCEEDED(hr)) hr = IAudioClient_GetBufferSize(w->client, &w->buffer_frames);
    if (SUCCEEDED(hr) && w->buffer_frames == 0) hr = E_FAIL;
    if (SUCCEEDED(hr)) {
        w->audio_event = CreateEventW(NULL, FALSE, FALSE, NULL);
        if (!w->audio_event) hr = E_OUTOFMEMORY;
    }
    if (SUCCEEDED(hr)) hr = IAudioClient_SetEventHandle(w->client, w->audio_event);
    if (SUCCEEDED(hr)) {
        hr = IAudioClient_GetService(w->client, &ZONDA_IID_IAudioRenderClient, (void **)&w->render);
    }
    if (FAILED(hr)) zonda_wasapi_out_close(w);
    return hr;
}
