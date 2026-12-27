// The macOS CoreAudio backend of the player: DefaultOutput AudioUnit at 48 kHz interleaved
// Float32 stereo, converting `AudioTimeStamp.mHostTime` + output device/stream latency into the
// `zonda_mono_ns()` clock domain for `sound_ring_render`, and publishing the default output name.
#include "sound_ring.h"

#include <AudioToolbox/AudioToolbox.h>
#include <CoreAudio/CoreAudio.h>
#include <CoreFoundation/CoreFoundation.h>
#include <mach/mach_time.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static struct {
    AudioComponentInstance unit;
    bool initialized;
    bool running;
    bool listener_added;
    mach_timebase_info_data_t timebase;
    _Atomic uint64_t output_latency_ns;
} CA;

static const AudioObjectPropertyAddress CA_DEFAULT_OUTPUT_ADDR = {
    kAudioHardwarePropertyDefaultOutputDevice,
    kAudioObjectPropertyScopeGlobal,
    kAudioObjectPropertyElementMain,
};

static void ca_refresh_device_info(void) {
    AudioDeviceID dev = kAudioObjectUnknown;
    UInt32 size = sizeof(dev);
    if (AudioObjectGetPropertyData(
            kAudioObjectSystemObject, &CA_DEFAULT_OUTPUT_ADDR, 0, NULL, &size, &dev) != noErr ||
        dev == kAudioObjectUnknown) {
        atomic_store_explicit(&CA.output_latency_ns, 0, memory_order_relaxed);
        sound_ring_set_output_name(NULL);
        return;
    }

    CFStringRef cf_name = NULL;
    size = sizeof(cf_name);
    AudioObjectPropertyAddress name_addr = {
        kAudioObjectPropertyName, // non-deprecated alias of kAudioDevicePropertyDeviceNameCFString ('lnam')
        kAudioObjectPropertyScopeGlobal,
        kAudioObjectPropertyElementMain,
    };
    if (AudioObjectGetPropertyData(dev, &name_addr, 0, NULL, &size, &cf_name) == noErr && cf_name) {
        char buf[SOUND_NAME_BYTES];
        if (CFStringGetCString(cf_name, buf, (CFIndex)sizeof(buf), kCFStringEncodingUTF8)) {
            sound_ring_set_output_name(buf);
        } else {
            sound_ring_set_output_name(NULL);
        }
        CFRelease(cf_name);
    } else {
        sound_ring_set_output_name(NULL);
    }

    Float64 rate = (Float64)SOUND_RATE;
    size = sizeof(rate);
    AudioObjectPropertyAddress rate_addr = {
        kAudioDevicePropertyNominalSampleRate,
        kAudioDevicePropertyScopeOutput,
        kAudioObjectPropertyElementMain,
    };
    if (AudioObjectGetPropertyData(dev, &rate_addr, 0, NULL, &size, &rate) != noErr || rate <= 0.0) {
        rate = (Float64)SOUND_RATE;
    }

    UInt32 dev_latency = 0;
    size = sizeof(dev_latency);
    AudioObjectPropertyAddress lat_addr = {
        kAudioDevicePropertyLatency,
        kAudioDevicePropertyScopeOutput,
        kAudioObjectPropertyElementMain,
    };
    (void)AudioObjectGetPropertyData(dev, &lat_addr, 0, NULL, &size, &dev_latency);

    UInt32 safety_offset = 0;
    size = sizeof(safety_offset);
    AudioObjectPropertyAddress safe_addr = {
        kAudioDevicePropertySafetyOffset,
        kAudioDevicePropertyScopeOutput,
        kAudioObjectPropertyElementMain,
    };
    (void)AudioObjectGetPropertyData(dev, &safe_addr, 0, NULL, &size, &safety_offset);

    UInt32 stream_latency = 0;
    AudioObjectPropertyAddress streams_addr = {
        kAudioDevicePropertyStreams,
        kAudioDevicePropertyScopeOutput,
        kAudioObjectPropertyElementMain,
    };
    UInt32 streams_size = 0;
    if (AudioObjectGetPropertyDataSize(dev, &streams_addr, 0, NULL, &streams_size) == noErr &&
        streams_size >= sizeof(AudioStreamID)) {
        AudioStreamID *streams = (AudioStreamID *)malloc(streams_size);
        if (streams) {
            if (AudioObjectGetPropertyData(dev, &streams_addr, 0, NULL, &streams_size, streams) == noErr &&
                streams_size >= sizeof(AudioStreamID)) {
                AudioObjectPropertyAddress slat_addr = {
                    kAudioStreamPropertyLatency,
                    kAudioObjectPropertyScopeGlobal,
                    kAudioObjectPropertyElementMain,
                };
                UInt32 sz = sizeof(stream_latency);
                (void)AudioObjectGetPropertyData(streams[0], &slat_addr, 0, NULL, &sz, &stream_latency);
            }
            free(streams);
        }
    }

    Float64 au_latency_sec = 0.0;
    if (CA.unit && CA.initialized) {
        UInt32 sz = sizeof(au_latency_sec);
        if (AudioUnitGetProperty(
                CA.unit, kAudioUnitProperty_Latency, kAudioUnitScope_Global, 0, &au_latency_sec, &sz) != noErr ||
            au_latency_sec < 0.0) {
            au_latency_sec = 0.0;
        }
    }

    uint64_t lat_frames = (uint64_t)dev_latency + (uint64_t)safety_offset + (uint64_t)stream_latency;
    double total_sec = (double)lat_frames / rate + au_latency_sec;
    uint64_t total_ns = (total_sec > 0.0 && total_sec < 2.0) ? (uint64_t)(total_sec * 1e9) : 0;
    atomic_store_explicit(&CA.output_latency_ns, total_ns, memory_order_relaxed);
}

static OSStatus ca_default_device_changed(
    AudioObjectID inObjectID,
    UInt32 inNumberAddresses,
    const AudioObjectPropertyAddress *inAddresses,
    void *inClientData
) {
    (void)inObjectID;
    (void)inNumberAddresses;
    (void)inAddresses;
    (void)inClientData;
    ca_refresh_device_info();
    return noErr;
}

static OSStatus ca_render_cb(
    void *inRefCon,
    AudioUnitRenderActionFlags *ioActionFlags,
    const AudioTimeStamp *inTimeStamp,
    UInt32 inBusNumber,
    UInt32 inNumberFrames,
    AudioBufferList *ioData
) {
    (void)inRefCon;
    (void)ioActionFlags;
    (void)inBusNumber;
    if (!ioData || ioData->mNumberBuffers < 1 || !ioData->mBuffers[0].mData) return noErr;
    float *out = (float *)ioData->mBuffers[0].mData;
    uint32_t cap = ioData->mBuffers[0].mDataByteSize / (2u * (uint32_t)sizeof(float));
    uint32_t frames = inNumberFrames < cap ? inNumberFrames : cap;

    uint64_t now_ns = zonda_mono_ns();
    uint64_t latency_ns = atomic_load_explicit(&CA.output_latency_ns, memory_order_relaxed);
    uint64_t due_ns = now_ns + latency_ns;
    if (inTimeStamp && (inTimeStamp->mFlags & kAudioTimeStampHostTimeValid) && CA.timebase.denom != 0) {
        uint64_t now_mach = mach_absolute_time();
        int64_t diff_ticks = (int64_t)(inTimeStamp->mHostTime - now_mach);
        int64_t diff_ns = (int64_t)(((__int128)diff_ticks * (int64_t)CA.timebase.numer) / (int64_t)CA.timebase.denom);
        int64_t target = (int64_t)now_ns + diff_ns + (int64_t)latency_ns;
        due_ns = target > 0 ? (uint64_t)target : now_ns;
    }

    sound_ring_render(out, frames, due_ns);
    ioData->mBuffers[0].mDataByteSize = frames * 2u * (uint32_t)sizeof(float);
    return noErr;
}

void player_sound_close(void) {
    if (CA.listener_added) {
        AudioObjectRemovePropertyListener(
            kAudioObjectSystemObject, &CA_DEFAULT_OUTPUT_ADDR, ca_default_device_changed, NULL);
        CA.listener_added = false;
    }
    if (CA.running) {
        AudioOutputUnitStop(CA.unit);
        CA.running = false;
    }
    if (CA.initialized) {
        AudioUnitUninitialize(CA.unit);
        CA.initialized = false;
    }
    if (CA.unit) {
        AudioComponentInstanceDispose(CA.unit);
        CA.unit = NULL;
    }
    memset(&CA, 0, sizeof(CA));
    sound_ring_clear();
}

// Opens a stereo 48 kHz Float32 DefaultOutput AudioUnit. 0: no audio output available.
uint64_t player_sound_open(uint64_t mute) {
    player_sound_close();
    sound_ring_reset(mute != 0);

    if (mach_timebase_info(&CA.timebase) != KERN_SUCCESS || CA.timebase.denom == 0) {
        CA.timebase.numer = 1;
        CA.timebase.denom = 1;
    }

    AudioComponentDescription desc = {
        .componentType = kAudioUnitType_Output,
        .componentSubType = kAudioUnitSubType_DefaultOutput,
        .componentManufacturer = kAudioUnitManufacturer_Apple,
        .componentFlags = 0,
        .componentFlagsMask = 0,
    };
    AudioComponent comp = AudioComponentFindNext(NULL, &desc);
    bool ok = comp && AudioComponentInstanceNew(comp, &CA.unit) == noErr && CA.unit;

    if (ok) {
        AudioStreamBasicDescription asbd = {
            .mSampleRate = (Float64)SOUND_RATE,
            .mFormatID = kAudioFormatLinearPCM,
            .mFormatFlags = kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked,
            .mBytesPerPacket = 2 * sizeof(float),
            .mFramesPerPacket = 1,
            .mBytesPerFrame = 2 * sizeof(float),
            .mChannelsPerFrame = 2,
            .mBitsPerChannel = 32,
        };
        ok = AudioUnitSetProperty(
            CA.unit, kAudioUnitProperty_StreamFormat, kAudioUnitScope_Input, 0, &asbd, sizeof(asbd)) == noErr;
    }
    if (ok) {
        AURenderCallbackStruct cb = { .inputProc = ca_render_cb, .inputProcRefCon = NULL };
        ok = AudioUnitSetProperty(
            CA.unit, kAudioUnitProperty_SetRenderCallback, kAudioUnitScope_Input, 0, &cb, sizeof(cb)) == noErr;
    }
    if (ok) {
        ok = AudioUnitInitialize(CA.unit) == noErr;
        if (ok) CA.initialized = true;
    }
    if (ok) {
        ca_refresh_device_info();
        if (AudioObjectAddPropertyListener(
                kAudioObjectSystemObject, &CA_DEFAULT_OUTPUT_ADDR, ca_default_device_changed, NULL) == noErr) {
            CA.listener_added = true;
        }
        ok = AudioOutputUnitStart(CA.unit) == noErr;
        if (ok) CA.running = true;
    }

    if (!ok) {
        fprintf(stderr, "player: no sound output, playing silent\n");
        player_sound_close();
    }
    return ok ? 1 : 0;
}
