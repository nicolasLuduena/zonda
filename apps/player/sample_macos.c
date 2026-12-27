// macOS CoreAudio playback backend for short samples (`sample.c`).
#include "sample_internal.h"

#include <AudioToolbox/AudioToolbox.h>

static OSStatus ca_sample_cb(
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
    Sample *s = (Sample *)inRefCon;
    if (!ioData || ioData->mNumberBuffers < 1 || !ioData->mBuffers[0].mData) return noErr;
    float *out = (float *)ioData->mBuffers[0].mData;
    uint32_t cap = ioData->mBuffers[0].mDataByteSize / (2u * (uint32_t)sizeof(float));
    uint32_t frames = inNumberFrames < cap ? inNumberFrames : cap;
    sample_render(s, out, frames);
    ioData->mBuffers[0].mDataByteSize = frames * 2u * (uint32_t)sizeof(float);
    return noErr;
}

bool sample_play_device(Sample *s) {
    s->gain = SAMPLE_FADE;
    AudioComponentDescription desc = {
        .componentType = kAudioUnitType_Output,
        .componentSubType = kAudioUnitSubType_DefaultOutput,
        .componentManufacturer = kAudioUnitManufacturer_Apple,
        .componentFlags = 0,
        .componentFlagsMask = 0,
    };
    AudioComponent comp = AudioComponentFindNext(NULL, &desc);
    AudioComponentInstance unit = NULL;
    bool initialized = false, running = false;
    bool ok = comp && AudioComponentInstanceNew(comp, &unit) == noErr && unit;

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
            unit, kAudioUnitProperty_StreamFormat, kAudioUnitScope_Input, 0, &asbd, sizeof(asbd)) == noErr;
    }
    if (ok) {
        AURenderCallbackStruct cb = { .inputProc = ca_sample_cb, .inputProcRefCon = s };
        ok = AudioUnitSetProperty(
            unit, kAudioUnitProperty_SetRenderCallback, kAudioUnitScope_Input, 0, &cb, sizeof(cb)) == noErr;
    }
    if (ok) {
        ok = AudioUnitInitialize(unit) == noErr;
        if (ok) initialized = true;
    }
    if (ok) {
        ok = AudioOutputUnitStart(unit) == noErr;
        if (ok) running = true;
    }

    uint32_t last = 0;
    for (int still = 0; ok;) {
        uint32_t at = atomic_load_explicit(&s->at, memory_order_acquire);
        if (at >= s->count || atomic_load_explicit(&s->faded, memory_order_acquire)) {
            zonda_sleep_ns(SAMPLE_TAIL_NS);
            break;
        }
        still = at == last ? still + 1 : 0;
        last = at;
        if (still > (atomic_load(&s->stop) ? 5 : SAMPLE_PATIENCE)) ok = false;
        zonda_sleep_ns(SAMPLE_STEP_NS);
    }

    if (running) AudioOutputUnitStop(unit);
    if (initialized) AudioUnitUninitialize(unit);
    if (unit) AudioComponentInstanceDispose(unit);
    return ok;
}
