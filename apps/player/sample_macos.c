// macOS CoreAudio playback backend for short samples (`sample.c`).
#include "audio_macos.h"
#include "sample_internal.h"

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
    ZondaCaOutput out = { 0 };
    bool ok = zonda_ca_output_init(&out, ca_sample_cb, s) && zonda_ca_output_start(&out);
    ok = sample_wait_until_done(s, ok);
    zonda_ca_output_close(&out);
    return ok;
}
