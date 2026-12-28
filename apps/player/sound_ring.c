// Shared lock-free sample ring and playback clock for all OS audio backends.
// The render path (`sound_ring_render`) takes no locks and makes no allocations.
#include "sound_ring.h"

#include <stdio.h>
#include <string.h>

// How loud the person wants it, in thousandths of full. Kept apart from `S`: it outlives the stream.
static _Atomic uint32_t loudness = 1000;
static SoundRing S;

static void mark(Mark *m, uint64_t cue, uint64_t at) {
    uint64_t q = atomic_load_explicit(&m->seq, memory_order_relaxed);
    atomic_store_explicit(&m->seq, q + 1, memory_order_relaxed);
    atomic_thread_fence(memory_order_release);
    atomic_store_explicit(&m->cue, cue, memory_order_relaxed);
    atomic_store_explicit(&m->at, at, memory_order_relaxed);
    atomic_store_explicit(&m->seq, q + 2, memory_order_release);
}

// Returns the cue, and its place in `*at`.
static uint64_t marked(const Mark *m, uint64_t *at) {
    uint64_t q0, q1, cue;
    do {
        q0 = atomic_load_explicit(&m->seq, memory_order_acquire);
        cue = atomic_load_explicit(&m->cue, memory_order_relaxed);
        *at = atomic_load_explicit(&m->at, memory_order_relaxed);
        atomic_thread_fence(memory_order_acquire);
        q1 = atomic_load_explicit(&m->seq, memory_order_relaxed);
    } while (q0 != q1 || (q0 & 1));
    return cue;
}

static void publish(uint64_t cue, uint64_t sample, uint64_t ns) {
    uint64_t q = atomic_load_explicit(&S.seq, memory_order_relaxed);
    atomic_store_explicit(&S.seq, q + 1, memory_order_relaxed);
    atomic_thread_fence(memory_order_release);
    atomic_store_explicit(&S.heard_cue, cue, memory_order_relaxed);
    atomic_store_explicit(&S.heard_sample, sample, memory_order_relaxed);
    atomic_store_explicit(&S.heard_ns, ns, memory_order_relaxed);
    atomic_store_explicit(&S.seq, q + 2, memory_order_release);
}

// A callback that runs late reads the clock of the cycle after its own, which is a buffer or two off.
// Only a time that stays different is a gap in the sound.
static uint64_t without_hiccup(uint64_t due) {
    int64_t off = (int64_t)(due - S.expect_ns);
    if (off > -SOUND_MS && off < SOUND_MS) S.odd = 0;
    else if (off > -50 * SOUND_MS && off < 50 * SOUND_MS && S.odd < 2) { S.odd++; return S.expect_ns; }
    return due;
}

// Moves to the newest cue once nothing of the last one is wanted any more. Never back: the decoder may
// have written over what was read.
static void enter_cue(void) {
    uint64_t first, cue = marked(&S.cued, &first);
    if (cue == S.cue) return;
    S.cue = cue;
    S.base = first;
    S.begun = false;
    if (first > atomic_load_explicit(&S.read, memory_order_relaxed))
        atomic_store_explicit(&S.read, first, memory_order_release);
}

// How many samples of cue `S.cue` the ring has from `r` on. Behind them may be those of a newer cue: the
// decoder names it before it writes any, so looking for it after `written` can't miss it.
static uint64_t left(uint64_t r) {
    uint64_t end = atomic_load_explicit(&S.written, memory_order_acquire), first;
    if (marked(&S.cued, &first) != S.cue && first < end) end = first;
    return end > r ? end - r : 0;
}

// Puts up to `n` samples into `out`, the gain going up or down by one step per sample. Returns how many.
static uint32_t copy(float *out, uint32_t n, bool up) {
    uint64_t r = atomic_load_explicit(&S.read, memory_order_relaxed), have = left(r);
    uint32_t i = 0;
    float loud = (float)atomic_load_explicit(&loudness, memory_order_relaxed) / 1000.0f;
    if (up && S.gain == 0) S.level = loud; // what starts from silence starts as loud as it is asked to be
    for (; i < n && i < have && (up || S.gain); i++) {
        if (!up) S.gain--;
        else if (S.gain < FADE) S.gain++;
        const float *s = &S.ring[((r + i) & (RING - 1)) * 2];
        if (S.level < loud) S.level = S.level + 1.0f / FADE < loud ? S.level + 1.0f / FADE : loud;
        else if (S.level > loud) S.level = S.level - 1.0f / FADE > loud ? S.level - 1.0f / FADE : loud;
        float g = S.mute ? 0.0f : (float)S.gain / FADE * S.level;
        out[i * 2] = s[0] * g;
        out[i * 2 + 1] = s[1] * g;
    }
    if (i == have && i < n) S.gain = 0;
    atomic_store_explicit(&S.read, r + i, memory_order_release);
    return i;
}

// Plays cue `S.cue` into `out`, whose first sample is heard at `due`. Every sample has its moment,
// counted from the start of the cue. If that has passed, because the server or the decoder was late or
// away, it is left out: the sound goes on where the picture is by now. A difference below a
// millisecond is only the speaker's clock, which the picture follows.
static void play(float *out, uint32_t n, uint64_t due) {
    int64_t off = (int64_t)(due - S.next_ns);
    if (S.begun && off > -SOUND_MS && off < SOUND_MS) S.next_ns = due;
    uint64_t skip = due > S.next_ns ? sound_ns_samples(due - S.next_ns) : 0;
    if (skip) {
        uint64_t r = atomic_load_explicit(&S.read, memory_order_relaxed), have = left(r), now = skip < have ? skip : have;
        atomic_store_explicit(&S.read, r + now, memory_order_release);
        S.next_ns += sound_samples_ns(now);
        S.gain = 0;
        if (now < skip) return;
    }
    uint64_t lead = S.next_ns > due ? sound_ns_samples(S.next_ns - due) : 0;
    if (lead >= n) return;
    uint64_t at = due + sound_samples_ns(lead), sample = atomic_load_explicit(&S.read, memory_order_relaxed) - S.base;
    uint32_t got = copy(out + lead * 2, n - (uint32_t)lead, true);
    if (got) { publish(S.cue, sample, at); S.begun = true; }
    if (S.begun && got < n - lead) atomic_fetch_add_explicit(&S.underruns, 1, memory_order_relaxed);
    S.next_ns = at + sound_samples_ns(got);
}

void sound_ring_reset(bool mute) {
    memset(&S, 0, sizeof(S));
    S.mute = mute;
    S.level = (float)atomic_load_explicit(&loudness, memory_order_relaxed) / 1000.0f;
}

void sound_ring_clear(void) {
    memset(&S, 0, sizeof(S));
}

void sound_ring_set_output_name(const char *name) {
    uint64_t words[SOUND_NAME_WORDS] = { 0 };
    if (name && name[0]) snprintf((char *)words, SOUND_NAME_BYTES, "%s", name);
    uint64_t q = atomic_load_explicit(&S.name_seq, memory_order_relaxed);
    atomic_store_explicit(&S.name_seq, q + 1, memory_order_relaxed);
    atomic_thread_fence(memory_order_release);
    for (uint32_t i = 0; i < SOUND_NAME_WORDS; i++)
        atomic_store_explicit(&S.name[i], words[i], memory_order_relaxed);
    atomic_store_explicit(&S.name_seq, q + 2, memory_order_release);
}

void sound_ring_render(float *out, uint32_t frames, uint64_t due_ns) {
    uint64_t due = without_hiccup(due_ns);
    memset(out, 0, (size_t)frames * 2 * sizeof(float));

    uint64_t from, cue = marked(&S.wanted, &from);
    uint32_t faded = S.gain && cue != S.cue ? copy(out, frames, false) : 0;
    if (S.gain == 0) enter_cue();
    if (cue && cue == S.cue) {
        if (S.asked != cue) { S.asked = cue; S.next_ns = from; }
        play(out + faded * 2, frames - faded, due + sound_samples_ns(faded));
    }

    S.expect_ns = due + sound_samples_ns(frames);
    atomic_store_explicit(&S.free_ns, S.expect_ns + sound_samples_ns(frames), memory_order_relaxed); // one buffer more may be on its way
    atomic_store_explicit(&S.ran_ns, zonda_mono_ns(), memory_order_release);
}

// Puts the name of what the sound goes to into `name` and returns its length, or 0 while that is not known. It
// waits for nobody: in the moment that the name changes it is not known either.
uint64_t player_sound_output(uint8_t *name, uint64_t len) {
    uint64_t words[SOUND_NAME_WORDS], q = atomic_load_explicit(&S.name_seq, memory_order_acquire);
    for (uint32_t i = 0; i < SOUND_NAME_WORDS; i++)
        words[i] = atomic_load_explicit(&S.name[i], memory_order_relaxed);
    atomic_thread_fence(memory_order_acquire);
    if ((q & 1) || atomic_load_explicit(&S.name_seq, memory_order_relaxed) != q) return 0;
    const char *s = (const char *)words;
    uint64_t n = 0;
    while (n < SOUND_NAME_BYTES && s[n] != '\0') n++;
    if (n > len) n = len;
    if (n > 0) memcpy(name, words, (size_t)n);
    return n;
}

// How loud to play from now on, in thousandths of full: 0 is silent. The clock goes on all the same.
void player_sound_volume(uint64_t thousandths) {
    atomic_store_explicit(&loudness, thousandths > 1000 ? 1000 : (uint32_t)thousandths, memory_order_relaxed);
}

// Plays `cue`, its first sample at `ns`.
void player_sound_play(uint64_t cue, uint64_t ns) { mark(&S.wanted, cue, ns); }

void ring_stop(void) { mark(&S.wanted, 0, 0); }

// Which sample of `cue` was or will be heard at `*ns`. 0 until some of it played.
uint64_t player_sound_heard(uint64_t cue, uint64_t *sample, uint64_t *ns) {
    uint64_t q0, q1, c;
    do {
        q0 = atomic_load_explicit(&S.seq, memory_order_acquire);
        c = atomic_load_explicit(&S.heard_cue, memory_order_relaxed);
        *sample = atomic_load_explicit(&S.heard_sample, memory_order_relaxed);
        *ns = atomic_load_explicit(&S.heard_ns, memory_order_relaxed);
        atomic_thread_fence(memory_order_acquire);
        q1 = atomic_load_explicit(&S.seq, memory_order_relaxed);
    } while (q0 != q1 || (q0 & 1));
    return q0 != 0 && c == cue;
}

// 1: enough of `cue` is decoded to start playing it.
uint64_t player_sound_ready(uint64_t cue) {
    uint64_t first;
    if (marked(&S.cued, &first) != cue) return 0;
    uint64_t r = atomic_load_explicit(&S.read, memory_order_acquire);
    return atomic_load_explicit(&S.written, memory_order_acquire) - (r > first ? r : first) >= ENOUGH;
}

// The first moment for which sound can still be handed over in time. 0: nothing takes it now.
uint64_t player_sound_free_ns(void) {
    uint64_t ran = atomic_load_explicit(&S.ran_ns, memory_order_acquire);
    return ran && zonda_mono_ns() < ran + 200 * SOUND_MS ? atomic_load_explicit(&S.free_ns, memory_order_relaxed) : 0;
}

uint64_t player_sound_underruns(void) { return atomic_load_explicit(&S.underruns, memory_order_relaxed); }

void ring_cue(uint64_t cue) { mark(&S.cued, cue, atomic_load_explicit(&S.written, memory_order_relaxed)); }

uint32_t ring_space(void) {
    uint64_t used = atomic_load_explicit(&S.written, memory_order_relaxed) - atomic_load_explicit(&S.read, memory_order_acquire);
    return used >= RING ? 0 : RING - (uint32_t)used;
}

void ring_write(const float *stereo, uint32_t frames) {
    uint64_t w = atomic_load_explicit(&S.written, memory_order_relaxed);
    for (uint32_t i = 0; i < frames; i++) {
        float *s = &S.ring[((w + i) & (RING - 1)) * 2];
        s[0] = stereo ? stereo[i * 2] : 0.0f;
        s[1] = stereo ? stereo[i * 2 + 1] : 0.0f;
    }
    atomic_store_explicit(&S.written, w + frames, memory_order_release);
}

// What the speaker would ask for, for a check without one: fills `stereo`, `len` floats, with pairs of which the first
// is heard at `due_ns`.
void player_sound_render(float *stereo, uint64_t len, uint64_t due_ns) {
    uint64_t frames = len / 2;
    sound_ring_render(stereo, frames > UINT32_MAX ? UINT32_MAX : (uint32_t)frames, due_ns);
}

// Takes samples as they lie in the ring, for a check without a speaker. Returns how many pairs.
uint64_t player_sound_take(float *stereo, uint64_t len) {
    enter_cue();
    uint64_t r = atomic_load_explicit(&S.read, memory_order_relaxed), have = left(r), n = len / 2 < have ? len / 2 : have;
    for (uint64_t i = 0; i < n * 2; i++) stereo[i] = S.ring[(r * 2 + i) & (RING * 2 - 1)];
    atomic_store_explicit(&S.read, r + n, memory_order_release);
    return n;
}
