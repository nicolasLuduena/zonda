// The Windows WASAPI backend of the player: shared-mode event-driven IAudioClient /
// IAudioRenderClient at 48 kHz interleaved Float32 stereo on a dedicated MTA render thread,
// computing presentation timestamps from IAudioClock::GetPosition + endpoint padding in the
// `zonda_mono_ns()` (QPC) domain, and publishing the default output's friendly name.
#include "audio_win.h"
#include "sound_ring.h"

#include <propsys.h>
#include <process.h>
#include <stdio.h>
#include <stdlib.h>

static const IID ZONDA_IID_IAudioClock = {
    0xCD63314F, 0x3FBA, 0x4A1B, { 0x81, 0x2C, 0xEF, 0x96, 0x35, 0x87, 0x28, 0xE7 }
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
    ZondaWasapiOut w;
    IAudioClock *clock = NULL;
    HMODULE avrt_mod = NULL;
    HANDLE avrt_handle = NULL;
    AvRevertMmThreadCharacteristicsFn avrt_revert = NULL;

    HRESULT hr = zonda_wasapi_out_open(&w);
    if (w.device) wasapi_publish_name(w.device);

    UINT64 clock_freq = 0;
    if (SUCCEEDED(hr)) {
        if (SUCCEEDED(IAudioClient_GetService(w.client, &ZONDA_IID_IAudioClock, (void **)&clock)) && clock) {
            if (FAILED(IAudioClock_GetFrequency(clock, &clock_freq))) clock_freq = 0;
        }
    }

    // Prefill the endpoint buffer with silence before starting so the first event arrives cleanly.
    uint64_t written_frames = 0;
    if (SUCCEEDED(hr)) {
        BYTE *buf = NULL;
        hr = IAudioRenderClient_GetBuffer(w.render, w.buffer_frames, &buf);
        if (SUCCEEDED(hr)) {
            hr = IAudioRenderClient_ReleaseBuffer(w.render, w.buffer_frames, AUDCLNT_BUFFERFLAGS_SILENT);
            if (SUCCEEDED(hr)) written_frames = w.buffer_frames;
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
        hr = IAudioClient_Start(w.client);
        if (SUCCEEDED(hr)) w.started = true;
    }

    WS.init_ok = SUCCEEDED(hr);
    SetEvent(WS.ready_event);

    if (WS.init_ok) {
        HANDLE handles[2] = { WS.stop_event, w.audio_event };
        for (;;) {
            DWORD wait = WaitForMultipleObjects(2, handles, FALSE, 200);
            if (wait == WAIT_OBJECT_0 || wait == WAIT_FAILED) break;

            UINT32 padding = 0;
            if (FAILED(IAudioClient_GetCurrentPadding(w.client, &padding))) break;
            UINT32 avail = w.buffer_frames > padding ? w.buffer_frames - padding : 0;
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
            if (FAILED(IAudioRenderClient_GetBuffer(w.render, avail, &buf))) break;
            sound_ring_render((float *)buf, avail, due_ns);
            if (FAILED(IAudioRenderClient_ReleaseBuffer(w.render, avail, 0))) break;
            written_frames += avail;
        }
    }

    if (w.started && w.client) { IAudioClient_Stop(w.client); w.started = false; }
    if (avrt_handle && avrt_revert) avrt_revert(avrt_handle);
    if (avrt_mod) FreeLibrary(avrt_mod);
    if (clock) IAudioClock_Release(clock);
    sound_ring_set_output_name(NULL);
    zonda_wasapi_out_close(&w);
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
