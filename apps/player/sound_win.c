// The Windows WASAPI backend of the player: shared-mode event-driven IAudioClient /
// IAudioRenderClient at 48 kHz interleaved Float32 stereo on a dedicated MTA render thread,
// computing presentation timestamps from IAudioClock::GetPosition + endpoint padding in the
// `zonda_mono_ns()` (QPC) domain, and publishing the default output's friendly name.
#ifndef COBJMACROS
#define COBJMACROS
#endif
#include "sound_ring.h"

#include <objbase.h>
#include <mmreg.h>
#include <mmdeviceapi.h>
#include <audioclient.h>
#include <propsys.h>
#include <process.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#ifndef AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
#define AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM 0x80000000U
#endif
#ifndef AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY
#define AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY 0x08000000U
#endif

// Explicit local GUID / PROPERTYKEY definitions avoid import-library gaps across Windows SDKs.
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
static const IID ZONDA_IID_IAudioClock = {
    0xCD63314F, 0x3FBA, 0x4A1B, { 0x81, 0x2C, 0xEF, 0x96, 0x35, 0x87, 0x28, 0xE7 }
};
static const GUID ZONDA_KSDATAFORMAT_SUBTYPE_IEEE_FLOAT = {
    0x00000003, 0x0000, 0x0010, { 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71 }
};
static const PROPERTYKEY ZONDA_PKEY_Device_FriendlyName = {
    { 0xA45C254E, 0xDF1C, 0x4EFD, { 0x80, 0x20, 0x67, 0xD1, 0x46, 0xA8, 0x50, 0xE0 } },
    14
};

typedef HANDLE (WINAPI *AvSetMmThreadCharacteristicsWFn)(LPCWSTR, LPDWORD);
typedef BOOL (WINAPI *AvRevertMmThreadCharacteristicsFn)(HANDLE);

static struct {
    HANDLE thread;
    HANDLE stop_event;
    HANDLE ready_event;
    bool init_ok;
} WS;

static void wasapi_publish_name(IMMDevice *device) {
    IPropertyStore *props = NULL;
    if (FAILED(IMMDevice_OpenPropertyStore(device, STGM_READ, &props)) || !props) {
        sound_ring_set_output_name(NULL);
        return;
    }
    PROPVARIANT pv;
    PropVariantInit(&pv);
    if (SUCCEEDED(IPropertyStore_GetValue(props, &ZONDA_PKEY_Device_FriendlyName, &pv)) &&
        pv.vt == VT_LPWSTR && pv.pwszVal) {
        char *utf8 = zonda_wide_to_utf8(pv.pwszVal);
        sound_ring_set_output_name(utf8);
        free(utf8);
    } else {
        sound_ring_set_output_name(NULL);
    }
    PropVariantClear(&pv);
    IPropertyStore_Release(props);
}

static unsigned __stdcall wasapi_thread_main(void *arg) {
    (void)arg;
    HRESULT com_hr = CoInitializeEx(NULL, COINIT_MULTITHREADED);
    bool com_init = SUCCEEDED(com_hr);

    IMMDeviceEnumerator *enumerator = NULL;
    IMMDevice *device = NULL;
    IAudioClient *client = NULL;
    IAudioRenderClient *render = NULL;
    IAudioClock *clock = NULL;
    HANDLE audio_event = NULL;
    HMODULE avrt_mod = NULL;
    HANDLE avrt_handle = NULL;
    AvRevertMmThreadCharacteristicsFn avrt_revert = NULL;
    bool started = false;

    HRESULT hr = com_init ? S_OK : com_hr;
    if (SUCCEEDED(hr)) {
        hr = CoCreateInstance(
            &ZONDA_CLSID_MMDeviceEnumerator, NULL, CLSCTX_ALL,
            &ZONDA_IID_IMMDeviceEnumerator, (void **)&enumerator);
    }
    if (SUCCEEDED(hr)) {
        hr = IMMDeviceEnumerator_GetDefaultAudioEndpoint(enumerator, eRender, eConsole, &device);
    }
    if (SUCCEEDED(hr)) {
        wasapi_publish_name(device);
        hr = IMMDevice_Activate(device, &ZONDA_IID_IAudioClient, CLSCTX_ALL, NULL, (void **)&client);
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

    DWORD stream_flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK |
        AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM |
        AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
    if (SUCCEEDED(hr)) {
        hr = IAudioClient_Initialize(
            client, AUDCLNT_SHAREMODE_SHARED, stream_flags, 0, 0, &wfx.Format, NULL);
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
        hr = IAudioClient_GetService(client, &ZONDA_IID_IAudioRenderClient, (void **)&render);
    }

    UINT64 clock_freq = 0;
    if (SUCCEEDED(hr)) {
        if (SUCCEEDED(IAudioClient_GetService(client, &ZONDA_IID_IAudioClock, (void **)&clock)) && clock) {
            if (FAILED(IAudioClock_GetFrequency(clock, &clock_freq))) clock_freq = 0;
        }
    }

    // Prefill the endpoint buffer with silence before starting so the first event arrives cleanly.
    uint64_t written_frames = 0;
    if (SUCCEEDED(hr)) {
        BYTE *buf = NULL;
        hr = IAudioRenderClient_GetBuffer(render, buffer_frames, &buf);
        if (SUCCEEDED(hr)) {
            hr = IAudioRenderClient_ReleaseBuffer(render, buffer_frames, AUDCLNT_BUFFERFLAGS_SILENT);
            if (SUCCEEDED(hr)) written_frames = buffer_frames;
        }
    }

    if (SUCCEEDED(hr)) {
        avrt_mod = LoadLibraryW(L"avrt.dll");
        if (avrt_mod) {
            AvSetMmThreadCharacteristicsWFn set_mm =
                (AvSetMmThreadCharacteristicsWFn)(void *)GetProcAddress(avrt_mod, "AvSetMmThreadCharacteristicsW");
            avrt_revert =
                (AvRevertMmThreadCharacteristicsFn)(void *)GetProcAddress(avrt_mod, "AvRevertMmThreadCharacteristics");
            DWORD task_idx = 0;
            if (set_mm) avrt_handle = set_mm(L"Pro Audio", &task_idx);
        }
        hr = IAudioClient_Start(client);
        if (SUCCEEDED(hr)) started = true;
    }

    WS.init_ok = SUCCEEDED(hr);
    SetEvent(WS.ready_event);

    if (WS.init_ok) {
        HANDLE handles[2] = { WS.stop_event, audio_event };
        for (;;) {
            DWORD wait = WaitForMultipleObjects(2, handles, FALSE, 200);
            if (wait == WAIT_OBJECT_0 || wait == WAIT_FAILED) break;

            UINT32 padding = 0;
            if (FAILED(IAudioClient_GetCurrentPadding(client, &padding))) break;
            UINT32 avail = buffer_frames > padding ? buffer_frames - padding : 0;
            if (avail == 0) continue;

            uint64_t now_ns = zonda_mono_ns();
            uint64_t due_ns = now_ns + sound_samples_ns(padding);
            if (clock && clock_freq > 0) {
                UINT64 dev_pos = 0, qpc_100ns = 0;
                if (SUCCEEDED(IAudioClock_GetPosition(clock, &dev_pos, &qpc_100ns)) && qpc_100ns > 0) {
                    uint64_t qpc_ns = (uint64_t)qpc_100ns * 100uLL;
                    int64_t qpc_age = (int64_t)(now_ns - qpc_ns);
                    if (qpc_age > -200 * SOUND_MS && qpc_age < 200 * SOUND_MS) {
                        uint64_t played_ns = (uint64_t)((unsigned __int128)dev_pos * 1000000000uLL / clock_freq);
                        uint64_t next_ns = sound_samples_ns(written_frames);
                        if (next_ns >= played_ns && next_ns - played_ns < 500uLL * (uint64_t)SOUND_MS) {
                            due_ns = qpc_ns + (next_ns - played_ns);
                        } else {
                            uint64_t played_frames = (uint64_t)((unsigned __int128)dev_pos * SOUND_RATE / clock_freq);
                            written_frames = played_frames + padding;
                            due_ns = qpc_ns + sound_samples_ns(padding);
                        }
                    }
                }
            }

            BYTE *buf = NULL;
            if (FAILED(IAudioRenderClient_GetBuffer(render, avail, &buf))) break;
            sound_ring_render((float *)buf, avail, due_ns);
            if (FAILED(IAudioRenderClient_ReleaseBuffer(render, avail, 0))) break;
            written_frames += avail;
        }
    }

    if (started && client) IAudioClient_Stop(client);
    if (avrt_handle && avrt_revert) avrt_revert(avrt_handle);
    if (avrt_mod) FreeLibrary(avrt_mod);
    if (clock) IAudioClock_Release(clock);
    if (render) IAudioRenderClient_Release(render);
    if (client) IAudioClient_Release(client);
    if (device) IMMDevice_Release(device);
    if (enumerator) IMMDeviceEnumerator_Release(enumerator);
    if (audio_event) CloseHandle(audio_event);
    sound_ring_set_output_name(NULL);
    if (com_init) CoUninitialize();
    return 0;
}

void player_sound_close(void) {
    if (WS.thread) {
        if (WS.stop_event) SetEvent(WS.stop_event);
        WaitForSingleObject(WS.thread, INFINITE);
        CloseHandle(WS.thread);
    }
    if (WS.stop_event) CloseHandle(WS.stop_event);
    if (WS.ready_event) CloseHandle(WS.ready_event);
    memset(&WS, 0, sizeof(WS));
    sound_ring_clear();
}

// Opens a stereo 48 kHz Float32 WASAPI shared-mode stream. 0: no audio endpoint available.
uint64_t player_sound_open(uint64_t mute) {
    player_sound_close();
    sound_ring_reset(mute != 0);

    WS.stop_event = CreateEventW(NULL, TRUE, FALSE, NULL);
    WS.ready_event = CreateEventW(NULL, TRUE, FALSE, NULL);
    if (!WS.stop_event || !WS.ready_event) {
        player_sound_close();
        return 0;
    }

    uintptr_t h = _beginthreadex(NULL, 0, wasapi_thread_main, NULL, 0, NULL);
    if (h == 0) {
        player_sound_close();
        return 0;
    }
    WS.thread = (HANDLE)h;
    WaitForSingleObject(WS.ready_event, INFINITE);

    if (!WS.init_ok) {
        fprintf(stderr, "player: no sound output, playing silent\n");
        player_sound_close();
        return 0;
    }
    return 1;
}
