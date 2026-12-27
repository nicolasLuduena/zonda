// Tests of sound_ring.c's ring and marks (and sound_linux.c's output tracking on Linux)
// without a sound server (run by sound_tests.blood).
#include "sound_ring.c"
#ifdef __linux__
#include "sound_linux.c"
#endif

#define CHECK(x) do { if (!(x)) { fprintf(stderr, "line %d: %s\n", __LINE__, #x); return 1; } } while (0)

static float out[2 * RING];

static void fill(uint32_t frames, float value) {
    static float in[2 * RING];
    for (uint32_t i = 0; i < frames * 2; i++) in[i] = value;
    ring_write(in, frames);
}

// Cue 1 plays at full gain and has `frames` samples of 1 left. Behind them is cue 2, all -1.
static void two_cues(uint32_t frames) {
    memset(&S, 0, sizeof(S));
    memset(out, 0, sizeof(out));
    ring_cue(1);
    enter_cue();
    S.gain = FADE;
    fill(frames, 1);
    ring_cue(2);
    fill(ENOUGH, -1);
}

static int fades_out_before_the_next_cue(void) {
    two_cues(100);
    CHECK(copy(out, 512, false) == 100);
    for (int i = 0; i < 200; i++) CHECK(out[i] > 0);
    for (int i = 200; i < 1024; i++) CHECK(out[i] == 0);
    CHECK(S.gain == 0 && S.read == 100);
    enter_cue();
    CHECK(S.cue == 2 && S.base == 100 && S.read == 100);
    CHECK(player_sound_ready(2) && !player_sound_ready(1));
    two_cues(1000); // enough for the whole fade
    CHECK(copy(out, 512, false) == FADE && S.gain == 0 && S.read == FADE);
    enter_cue();
    CHECK(S.read == 1000);
    return 0;
}

static int plays_and_skips_no_further_than_its_cue(void) {
    two_cues(100);
    play(out, 512, 0);
    CHECK(S.read == 100 && out[199] > 0 && out[200] == 0);
    two_cues(100);
    S.next_ns = 1;
    play(out, 512, 1000 * SOUND_MS);
    CHECK(S.read == 100 && out[0] == 0);
    return 0;
}

static int never_reads_back(void) {
    two_cues(100);
    S.read = 300;
    CHECK(copy(out, 512, false) == 0 && S.gain == 0);
    enter_cue();
    CHECK(S.cue == 2 && S.base == 100 && S.read == 300);
    return 0;
}

static int turns_down_without_a_step(void) {
    two_cues(4 * FADE);
    S.level = 1.0f;
    for (uint32_t i = 0; i < 8 * FADE; i++) S.ring[i] = 1.0f;
    CHECK(copy(out, FADE, true) == FADE && out[2 * FADE - 1] == 1.0f);
    player_sound_volume(500);
    CHECK(copy(out, 2 * FADE, true) == 2 * FADE);
    for (uint32_t i = 1; i < 2 * FADE; i++) CHECK(out[i * 2] <= out[i * 2 - 2] && out[i * 2 - 2] - out[i * 2] < 0.01f);
    CHECK(out[4 * FADE - 1] == 0.5f);
    player_sound_volume(0);
    uint64_t before = S.read;
    CHECK(copy(out, FADE, true) == FADE && out[2 * FADE - 1] == 0.0f && S.read == before + FADE);
    player_sound_volume(5000);
    CHECK(loudness == 1000);
    return 0;
}

// The volume moved while nothing played: what is heard first already has it.
static int starts_as_loud_as_asked(void) {
    two_cues(4 * FADE);
    S.gain = 0;
    S.level = 1.0f; // as it was when the film was paused
    player_sound_volume(0);
    CHECK(copy(out, 2 * FADE, true) == 2 * FADE);
    for (uint32_t i = 0; i < 4 * FADE; i++) CHECK(out[i] == 0.0f);
    two_cues(4 * FADE);
    S.gain = 0;
    S.level = 0.0f;
    player_sound_volume(1000);
    CHECK(copy(out, FADE, true) == FADE && out[0] > 0.0f && out[FADE] > 0.5f && out[2 * FADE - 1] == 1.0f);
    return 0;
}

static int counts_long_times(void) {
    uint64_t year = 365uLL * 86400;
    CHECK(sound_ns_samples(year * 1000000000uLL) == year * SOUND_RATE);
    CHECK(sound_samples_ns(year * SOUND_RATE) == year * 1000000000uLL);
    return 0;
}

static _Atomic bool over;
static void *write_marks(void *arg) {
    (void)arg;
    for (uint64_t n = 1; !over; n++) mark(&S.wanted, n, n * 3);
    return NULL;
}
static int marks_are_whole(void) {
    memset(&S, 0, sizeof(S));
    over = false;
    zonda_thread_t thread;
    uint64_t at, last = 0;
    bool ok = zonda_thread_create(&thread, write_marks, NULL) == 0;
    CHECK(ok);
    for (int i = 0; i < 2000000 && ok; i++) {
        uint64_t cue = marked(&S.wanted, &at);
        ok = at == cue * 3 && cue >= last;
        last = cue;
    }
    over = true;
    zonda_thread_join(thread);
    CHECK(ok);
    return 0;
}

static uint64_t heard_from(char *name) {
    memset(name, 0, SOUND_NAME_BYTES);
    return player_sound_output((uint8_t *)name, SOUND_NAME_BYTES);
}

static int names_the_output_only_while_it_is_known(void) {
    char name[SOUND_NAME_BYTES];
    memset(&S, 0, sizeof(S));
    CHECK(heard_from(name) == 0);
#ifdef __linux__
    memset(&PW, 0, sizeof(PW));
    struct spa_dict_item items[] = { { PW_KEY_MEDIA_CLASS, "Audio/Sink" }, { PW_KEY_NODE_DESCRIPTION, "Speaker" } };
    struct spa_dict props = { 0, 2, items };
    on_global(NULL, 7, 0, PW_TYPE_INTERFACE_Node, 0, &props);
    CHECK(heard_from(name) == 0); // it is there, but the sound doesn't go to it
    PW.feeds[0] = (Feed){ 9, 7 };
    tell_output();
    CHECK(heard_from(name) == 7 && strcmp(name, "Speaker") == 0);
    on_registry_gone(NULL); // the server went away
    CHECK(heard_from(name) == 0 && !PW.outputs[0].id && !PW.feeds[0].link);
#else
    sound_ring_set_output_name("Speaker");
    CHECK(heard_from(name) == 7 && strcmp(name, "Speaker") == 0);
    sound_ring_set_output_name(NULL);
    CHECK(heard_from(name) == 0);
#endif
    return 0;
}

static int render_advances_clock_and_plays(void) {
    sound_ring_reset(false);
    player_sound_volume(1000);
    ring_cue(1);
    fill(1024, 0.5f);
    uint64_t t0 = zonda_mono_ns();
    player_sound_play(1, t0);
    sound_ring_render(out, 512, t0);
    uint64_t sample = 999, ns = 0;
    CHECK(player_sound_heard(1, &sample, &ns) == 1 && sample == 0 && ns == t0);
    CHECK(player_sound_free_ns() > t0);
    CHECK(out[511 * 2] > 0.49f);
    return 0;
}

int main(void) {
    return fades_out_before_the_next_cue() | plays_and_skips_no_further_than_its_cue() | never_reads_back() |
        turns_down_without_a_step() | starts_as_loud_as_asked() | counts_long_times() |
        names_the_output_only_while_it_is_known() | render_advances_clock_and_plays() | marks_are_whole();
}
