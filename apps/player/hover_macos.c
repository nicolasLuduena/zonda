// macOS CoreAudio playback backend for Smart Media hover preview audio (`hover.c`).
#include "hover_internal.h"

#include <stdlib.h>

#include <AudioToolbox/AudioToolbox.h>

struct HoverAudioDev {
    AudioComponentInstance unit;
    bool initialized;
    bool running;
    HoverAudioSession *a;
};

static OSStatus ca_hover_cb(
    void *inRefCon,
    AudioUnitRenderActionFlags *ioActionFlags,
    const AudioTimeStamp *inTimeStamp,
    UInt32 inBusNumber,
    UInt32 inNumberFrames,
    AudioBufferList *ioData
) {
    (void)ioActionFlags;
    (void)inTimeStamp;
    (void)inBusNumber;
    HoverAudioDev *dev = (HoverAudioDev *)inRefCon;
    if (!ioData || ioData->mNumberBuffers < 1 || !ioData->mBuffers[0].mData) return noErr;
    float *out = (float *)ioData->mBuffers[0].mData;
    uint32_t cap = ioData->mBuffers[0].mDataByteSize / (2u * (uint32_t)sizeof(float));
    uint32_t frames = inNumberFrames < cap ? inNumberFrames : cap;
    hover_audio_render(dev->a, out, frames);
    ioData->mBuffers[0].mDataByteSize = frames * 2u * (uint32_t)sizeof(float);
    return noErr;
}

HoverAudioDev *hover_audio_dev_open(HoverAudioSession *a) {
    HoverAudioDev *dev = calloc(1, sizeof(*dev));
    if (!dev) return NULL;
    dev->a = a;

    AudioComponentDescription desc = {
        .componentType = kAudioUnitType_Output,
        .componentSubType = kAudioUnitSubType_DefaultOutput,
        .componentManufacturer = kAudioUnitManufacturer_Apple,
        .componentFlags = 0,
        .componentFlagsMask = 0,
    };
    AudioComponent comp = AudioComponentFindNext(NULL, &desc);
    bool ok = comp && AudioComponentInstanceNew(comp, &dev->unit) == noErr && dev->unit;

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
            dev->unit, kAudioUnitProperty_StreamFormat, kAudioUnitScope_Input, 0, &asbd, sizeof(asbd)) == noErr;
    }
    if (ok) {
        AURenderCallbackStruct cb = { .inputProc = ca_hover_cb, .inputProcRefCon = dev };
        ok = AudioUnitSetProperty(
            dev->unit, kAudioUnitProperty_SetRenderCallback, kAudioUnitScope_Input, 0, &cb, sizeof(cb)) == noErr;
    }
    if (ok) {
        ok = AudioUnitInitialize(dev->unit) == noErr;
        if (ok) dev->initialized = true;
    }
    if (ok) {
        ok = AudioOutputUnitStart(dev->unit) == noErr;
        if (ok) dev->running = true;
    }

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
    if (dev->running) AudioOutputUnitStop(dev->unit);
    if (dev->initialized) AudioUnitUninitialize(dev->unit);
    if (dev->unit) AudioComponentInstanceDispose(dev->unit);
    free(dev);
}
