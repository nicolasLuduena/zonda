// The sound of a film: every clip that is heard, mixed in step into the ring sound.c plays. One thread
// goes round the timeline for ever, a second or so ahead of the speaker.
//
// A film sounds as it exports: the sums below are those of apps/mix, sample for sample, and Blood works
// out the clips' samples with that package's own functions (film.blood).
#define _GNU_SOURCE
#include "source.h"

#include <math.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdlib.h>
#include <string.h>

#define BLOCK 1024    // samples mixed at once
#define SPENT 16384   // samples a voice keeps behind it at most

// Plays from sample `start` to `end` of the timeline: sample `src` of its file and on, `num`/`den` as
// fast, up to `src_end`.
typedef struct {
    char *path;
    int64_t start, end, src, src_end;
    uint64_t num, den;
    double gain;
} Clip;

typedef struct { int64_t duration; uint64_t count, room; Clip *clips; } Plan;

// A clip being heard: its file, and the samples read from it that are not used up.
typedef struct {
    bool open, ended;
    Decoding d;
    AVFrame *frame;
    float *have;                // stereo
    int64_t first, count, room; // `have` holds samples `first` to `first + count` of the file
} Voice;

static struct {
    pthread_t thread;
    bool started;
    pthread_mutex_t mu;
    pthread_cond_t cv;
    _Atomic bool quit;
    _Atomic uint64_t cue;       // raised when what is mixed stops being wanted
    uint64_t writing;           // the thread's own: the cue it mixes for
    Plan *making;               // the UI thread's own
    Plan *next;                 // under mu: for the thread to take with the next cue
    int64_t from;               // under mu: the cue's first sample, on the clock that keeps counting
} M = { .mu = PTHREAD_MUTEX_INITIALIZER, .cv = PTHREAD_COND_INITIALIZER };

static bool stale(void) { return atomic_load(&M.quit) || atomic_load(&M.cue) != M.writing; }
static bool gone(const void *who, uint64_t job) { (void)who; (void)job; return stale(); }

static void plan_free(Plan *p) {
    if (!p) return;
    for (uint64_t i = 0; i < p->count; i++) free(p->clips[i].path);
    free(p->clips);
    free(p);
}

// ---- Voices

static bool keep(void *to, float *stereo, int64_t frames) {
    Voice *v = to;
    if (v->count + frames > v->room) {
        int64_t room = (v->count + frames) * 2;
        float *more = realloc(v->have, (size_t)room * 2 * sizeof(float));
        if (!more) return false;
        v->have = more;
        v->room = room;
    }
    float *out = v->have + v->count * 2;
    for (int64_t i = 0; i < frames * 2; i++) out[i] = isfinite(stereo[i]) ? fminf(fmaxf(stereo[i], -1.0f), 1.0f) : 0.0f;
    v->count += frames;
    return true;
}

static void voice_close(Voice *v) {
    if (v->open) decoding_close(&v->d);
    av_frame_free(&v->frame);
    free(v->have);
    *v = (Voice){ 0 };
}

static void voice_open(Voice *v, const Clip *c, int64_t from) {
    *v = (Voice){ .open = true, .first = from, .frame = av_frame_alloc() };
    // A clip starts as it exports. Where export never starts, there is time for what a low-rate MP3 needs:
    // its frames lean on data up to half a second back.
    v->d = (Decoding){ .early = from > c->src ? TICKS / 2 : 0, .from = from, .until = c->src_end, .sink = keep, .to = v, .src.gone = gone };
    v->ended = !v->frame || !decoding_open(&v->d, c->path);
}

// Reads on until the voice has the samples before `until`, or its file has no more.
static void voice_read(Voice *v, const Clip *c, int64_t until) {
    while (!v->ended && v->first + v->count < until && !stale()) {
        Decoded r = v->d.at < v->d.until ? decoding_step(&v->d, v->frame) : BROKEN;
        if (r == MORE) continue;
        if (stale()) return;
        if (r == MISSED && decoding_restart(&v->d, c->path)) continue;
        if (r == ENDED) decoding_flush(&v->d);
        v->ended = true;
    }
}

static void voice_spend(Voice *v, int64_t before) {
    int64_t n = before - v->first;
    if (n < SPENT) return;
    if (n > v->count) n = v->count;
    memmove(v->have, v->have + n * 2, (size_t)(v->count - n) * 2 * sizeof(float));
    v->first += n;
    v->count -= n;
}

// Adds what the clip plays from sample `lo` to `hi` of the timeline to `sum`, which starts at `lo`.
static void voice_add(Voice *v, const Clip *c, int64_t lo, int64_t hi, double *sum) {
    unsigned __int128 off = (unsigned __int128)(uint64_t)(lo - c->start) * c->num;
    int64_t at = c->src + (int64_t)(off / c->den);
    uint64_t part = (uint64_t)(off % c->den), step = c->num / c->den, more = c->num % c->den;
    if (!v->open) voice_open(v, c, at);
    int64_t last = c->src + (int64_t)((unsigned __int128)(uint64_t)(hi - 1 - c->start) * c->num / c->den);
    voice_read(v, c, last + 2 < c->src_end ? last + 2 : c->src_end);
    int64_t end = v->first + v->count;
    for (int64_t k = 0; k < hi - lo && at < end; k++) {
        const float *s = v->have + (at - v->first) * 2;
        double l = s[0], r = s[1];
        if (part && at + 1 < end) {
            double t = (double)part / (double)c->den;
            l += ((double)s[2] - l) * t;
            r += ((double)s[3] - r) * t;
        }
        sum[k * 2] += l * c->gain;
        sum[k * 2 + 1] += r * c->gain;
        at += (int64_t)step;
        part += more; // less than 2 * den, which Rust's i64 rates leave room for
        if (part >= c->den) { part -= c->den; at++; }
    }
    voice_spend(v, at < end ? at : end);
}

// ---- The mix

// The limiter: straight up to 0.95, then bent so that it never passes 1.
static float limit(double s) {
    if (!isfinite(s)) return 0.0f;
    double size = fabs(s), out = size <= 0.95 ? s : copysign(0.95 + (1.0 - 0.95) * tanh((size - 0.95) / (1.0 - 0.95)), s);
    return fminf(fmaxf((float)out, -1.0f), 1.0f);
}

// The first sample of the timeline's `n`th round.
static int64_t round_start(const Plan *p, int64_t n) { return (int64_t)((__int128)n * p->duration / SAMPLE_TICKS); }

// Mixes from sample `at` on, on the clock that keeps counting, up to BLOCK of them but not past the end
// of a round. `*turn` is the round that the voices are in. Returns how many.
static int64_t mix(const Plan *p, Voice *voices, int64_t *turn, int64_t at, float *out) {
    static double sum[BLOCK * 2];
    memset(sum, 0, sizeof(sum));
    if (p->duration < SAMPLE_TICKS) { memset(out, 0, BLOCK * 2 * sizeof(float)); return BLOCK; }
    int64_t n = (int64_t)((__int128)at * SAMPLE_TICKS / p->duration);
    while (round_start(p, n + 1) <= at) n++;
    if (n != *turn) for (uint64_t i = 0; i < p->count; i++) voice_close(&voices[i]);
    *turn = n;
    int64_t base = round_start(p, n), lo = at - base, left = round_start(p, n + 1) - at;
    int64_t hi = lo + (left < BLOCK ? left : BLOCK);
    for (uint64_t i = 0; i < p->count; i++) {
        const Clip *c = &p->clips[i];
        int64_t from = lo > c->start ? lo : c->start, to = hi < c->end ? hi : c->end;
        if (from < to) voice_add(&voices[i], c, from, to, sum + (from - lo) * 2);
        if (hi >= c->end) voice_close(&voices[i]);
    }
    for (int64_t i = 0; i < (hi - lo) * 2; i++) out[i] = limit(sum[i]);
    return hi - lo;
}

// Waits until the ring has room, or until something else is wanted: false.
static bool room_for(uint32_t frames) {
    while (!stale() && ring_space() < frames) {
        struct timespec t;
        clock_gettime(CLOCK_MONOTONIC, &t);
        t.tv_nsec += 20000000;
        if (t.tv_nsec >= 1000000000) { t.tv_nsec -= 1000000000; t.tv_sec++; }
        pthread_mutex_lock(&M.mu);
        if (!stale()) pthread_cond_clockwait(&M.cv, &M.mu, CLOCK_MONOTONIC, &t);
        pthread_mutex_unlock(&M.mu);
    }
    return !stale();
}

static void *mixer_main(void *arg) {
    (void)arg;
    static float out[BLOCK * 2];
    Plan *plan = NULL;
    Voice *voices = NULL;
    for (;;) {
        pthread_mutex_lock(&M.mu);
        while (!stale()) pthread_cond_wait(&M.cv, &M.mu);
        bool quit = atomic_load(&M.quit);
        for (uint64_t i = 0; plan && i < plan->count; i++) voice_close(&voices[i]);
        if (M.next || quit) {
            plan_free(plan);
            free(voices);
            plan = M.next;
            M.next = NULL;
            voices = plan ? calloc(plan->count + 1, sizeof(Voice)) : NULL;
        }
        M.writing = atomic_load(&M.cue);
        int64_t at = M.from;
        pthread_mutex_unlock(&M.mu);
        if (quit) { plan_free(plan); free(voices); return NULL; }
        if (!plan || !voices) continue;
        ring_cue(M.writing);
        int64_t turn = -1;
        while (room_for(BLOCK)) {
            int64_t n = mix(plan, voices, &turn, at, out);
            if (stale()) break;
            ring_write(out, (uint32_t)n);
            at += n;
        }
    }
}

// Starts a list of clips for a timeline of `duration` ticks. player_mix_cue() puts it to use.
void player_mix_plan(int64_t duration) {
    plan_free(M.making);
    M.making = calloc(1, sizeof(Plan));
    if (M.making) M.making->duration = duration;
}

// Adds the clip that plays from sample `start` to `end` of the timeline. See `Clip`.
void player_mix_add(const uint8_t *path, uint64_t len, int64_t start, int64_t end, int64_t src, int64_t src_end, uint64_t num, uint64_t den, float gain) {
    Plan *p = M.making;
    if (!p || !path || den == 0 || start < 0 || end <= start || gain == 0.0f) return;
    if (p->count == p->room) {
        uint64_t room = p->room * 2 + 8;
        Clip *more = realloc(p->clips, room * sizeof(Clip));
        if (!more) return;
        p->clips = more;
        p->room = room;
    }
    char *own = strndup((const char *)path, len);
    if (own) p->clips[p->count++] = (Clip){ own, start, end, src, src_end, num, den, (double)gain };
}

// Stops the sound, and mixes from sample `from` on, on the clock that keeps counting, for `cue`.
void player_mix_cue(uint64_t cue, int64_t from) {
    ring_stop();
    pthread_mutex_lock(&M.mu);
    if (M.making) { plan_free(M.next); M.next = M.making; M.making = NULL; }
    M.from = from;
    atomic_store(&M.cue, cue);
    if (!M.started) M.started = pthread_create(&M.thread, NULL, mixer_main, NULL) == 0;
    pthread_cond_signal(&M.cv);
    pthread_mutex_unlock(&M.mu);
}

// Stops the thread. A film can be opened again afterwards.
void player_mix_close(void) {
    pthread_mutex_lock(&M.mu);
    atomic_store(&M.quit, true);
    pthread_cond_signal(&M.cv);
    pthread_mutex_unlock(&M.mu);
    if (M.started) pthread_join(M.thread, NULL);
    M.started = false;
    plan_free(M.making);
    plan_free(M.next);
    M.making = M.next = NULL;
    atomic_store(&M.quit, false);
    atomic_store(&M.cue, 0);
    M.writing = 0;
}
