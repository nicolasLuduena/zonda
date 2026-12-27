// Shared macOS CoreAudio DefaultOutput AudioUnit setup (48 kHz interleaved Float32 stereo)
// used by `sound_macos.c` and `sample_macos.c`.
#pragma once
#include "media.h"

#include <AudioToolbox/AudioToolbox.h>

typedef struct {
    AudioComponentInstance unit;
    bool initialized;
    bool running;
} ZondaCaOutput;

static inline void zonda_ca_output_close(ZondaCaOutput *o) {
    if (o->running) {
        AudioOutputUnitStop(o->unit);
        o->running = false;
    }
    if (o->initialized) {
        AudioUnitUninitialize(o->unit);
        o->initialized = false;
    }
    if (o->unit) {
        AudioComponentInstanceDispose(o->unit);
        o->unit = NULL;
    }
}

static inline bool zonda_ca_output_init(ZondaCaOutput *o, AURenderCallback cb_fn, void *refcon) {
    *o = (ZondaCaOutput){ 0 };
    AudioComponentDescription desc = {
        .componentType = kAudioUnitType_Output,
        .componentSubType = kAudioUnitSubType_DefaultOutput,
        .componentManufacturer = kAudioUnitManufacturer_Apple,
        .componentFlags = 0,
        .componentFlagsMask = 0,
    };
    AudioComponent comp = AudioComponentFindNext(NULL, &desc);
    if (!comp || AudioComponentInstanceNew(comp, &o->unit) != noErr || !o->unit) return false;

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
    if (AudioUnitSetProperty(
            o->unit, kAudioUnitProperty_StreamFormat, kAudioUnitScope_Input, 0, &asbd, sizeof(asbd)) != noErr) {
        zonda_ca_output_close(o);
        return false;
    }
    AURenderCallbackStruct cb = { .inputProc = cb_fn, .inputProcRefCon = refcon };
    if (AudioUnitSetProperty(
            o->unit, kAudioUnitProperty_SetRenderCallback, kAudioUnitScope_Input, 0, &cb, sizeof(cb)) != noErr) {
        zonda_ca_output_close(o);
        return false;
    }
    if (AudioUnitInitialize(o->unit) != noErr) {
        zonda_ca_output_close(o);
        return false;
    }
    o->initialized = true;
    return true;
}

static inline bool zonda_ca_output_start(ZondaCaOutput *o) {
    if (AudioOutputUnitStart(o->unit) != noErr) return false;
    o->running = true;
    return true;
}
