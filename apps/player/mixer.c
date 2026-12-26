// The sound of a film: every clip that is heard, mixed in step into the ring sound.c plays. One thread
// goes round the timeline for ever, a second or so ahead of the speaker.
//
// A film sounds as it exports: the sums below are those of apps/mix, sample for sample, and Blood works
// out the clips' samples with that package's own functions (film.blood).
//
// When the sound of a clip can't be read, the thread goes on without it and leaves word of that for the UI
// thread, in a small queue without locks. The realtime callback of sound.c has no part in it.
#define _GNU_SOURCE
#include "source.h"

#include <math.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdlib.h>
#include <string.h>

#define BLOCK 1024    // samples mixed at once
#define SPENT 16384   // samples a voice keeps behind it at most
#define NEWS 64       // that wait for the UI thread at most, a power of two. The rest wait with their clips
#define LOOK_NS 1000000000uLL // between two looks at whether a file that is heard was replaced
#define TRIFLE (SOUND_RATE / 10) // samples that a broken file may lack at the clip's end without a word

// What is known of a clip's sound. film.blood reads these numbers.
enum { UNKNOWN, FINE, REFUSED, DAMAGED, SILENT, GONE, LOCKED, UNREADABLE };

// Plays from sample `start` to `end` of the timeline: sample `src` of its file and on, `num`/`den` as
// fast, up to `src_end`.
typedef struct {
    char *path;
    int64_t start, end, src, src_end;
    uint64_t num, den;
    double gain;
    uint64_t id;    // its turn among those that were added to the plan
    bool may_be_silent; // a file without sound is fine: it is there for its pictures
    // The thread's own: how the sound is, and what it said of that last.
    int state, told;
    // Up to which sample a file broke off that gave some before, and which file that was.
    int64_t bad_to;
    struct stat bad_file;
} Clip;

// `asked`: how many clips were to be added, also those that were not.
typedef struct { uint64_t number; int64_t duration; uint64_t asked, count, room; Clip *clips; } Plan;

typedef struct { uint64_t plan, clip; int state; } News;

// A clip being heard: its file, and the samples read from it that are not used up.
typedef struct {
    bool open, ended;
    int state;                  // UNKNOWN while nothing is wrong
    struct stat file;           // what was at the path when it was opened, or nothing
    uint64_t looked_ns;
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
    uint64_t plans;             // the UI thread's own: how many there were
    News news[NEWS];
    _Atomic uint64_t put, taken; // of `news`: by the thread, and by the UI thread
    _Atomic bool owes;          // the thread found no room for some news. It says them when there is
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

// What an error of FFmpeg's means for whoever wants to hear the file.
static int state_of(int error) {
    switch (error) {
    case AVERROR(ENOENT): case AVERROR(ENOTDIR): return GONE;
    case AVERROR(EACCES): case AVERROR(EPERM): return LOCKED;
    case AVERROR_STREAM_NOT_FOUND: return SILENT;
    case AVERROR(EINVAL): case AVERROR(ERANGE): case AVERROR(ENOSYS): case AVERROR_INVALIDDATA: case AVERROR_EOF:
    case AVERROR_DECODER_NOT_FOUND: case AVERROR_PATCHWELCOME: return REFUSED;
    default: return UNREADABLE;
    }
}

static void voice_close(Voice *v) {
    if (v->open) decoding_close(&v->d);
    av_frame_free(&v->frame);
    free(v->have);
    *v = (Voice){ 0 };
}

// Whether something else than a plain file is at the path, which was resolved when the project was read: by
// now a link there may lead out of the project. `*file` is what is there, or nothing.
static bool strange(const char *path, struct stat *file) {
    if (lstat(path, file) == 0) return !S_ISREG(file->st_mode);
    *file = (struct stat){ 0 };
    return false; // opening it says why
}

static void voice_open(Voice *v, const Clip *c, int64_t from) {
    *v = (Voice){ .open = true, .first = from, .frame = av_frame_alloc(), .looked_ns = mono_ns() };
    // A clip starts as it exports. Where export never starts, there is time for what a low-rate MP3 needs:
    // its frames lean on data up to half a second back.
    v->d = (Decoding){ .early = from > c->src ? TICKS / 2 : 0, .from = from, .until = c->src_end, .sink = keep, .to = v, .src.gone = gone };
    if (strange(c->path, &v->file)) { v->ended = true; v->state = REFUSED; return; }
    v->ended = !v->frame || !decoding_open(&v->d, c->path);
    if (v->ended) v->state = v->frame ? state_of(v->d.src.error) : UNREADABLE;
}

// Whether somebody put another file at the path since the voice opened it, or wrote to it. One that is
// only gone plays on: it is open.
static bool voice_replaced(Voice *v, const Clip *c) {
    uint64_t now = mono_ns();
    if (now < v->looked_ns + LOOK_NS) return false;
    v->looked_ns = now;
    struct stat file;
    return lstat(c->path, &file) == 0 && !same_file(&file, &v->file);
}

// What is wrong with a file that gave no more after `r`, though the clip goes on.
static int voice_fault(const Voice *v, const Clip *c, Decoded r) {
    int error = v->d.src.error;
    if (v->d.any && c->src_end - (v->first + v->count) <= TRIFLE) return UNKNOWN;
    if (error) return v->d.any && error == AVERROR_INVALIDDATA ? DAMAGED : state_of(error);
    if (r == BROKEN) return DAMAGED;
    if (v->d.any) return UNKNOWN;
    // An empty track, as some cameras write, or one that says how long it is and has nothing to show for it.
    return v->d.src.fed || (v->d.src.fmt && v->d.src.fmt->streams[v->d.src.stream]->duration > 0) ? DAMAGED : SILENT;
}

// Reads on until the voice has the samples before `until`, or its file has no more.
static void voice_read(Voice *v, const Clip *c, int64_t until) {
    while (!v->ended && v->first + v->count < until && !stale()) {
        if (v->d.at >= v->d.until) { v->ended = true; return; }
        Decoded r = decoding_step(&v->d, v->frame);
        if (r == MORE) continue;
        if (stale()) return;
        struct stat file; // to start over may open it again
        if (r == MISSED && !strange(c->path, &file) && decoding_restart(&v->d, c->path)) continue;
        if (stale()) return;
        if (r == ENDED) decoding_flush(&v->d);
        v->ended = true;
        v->state = voice_fault(v, c, r);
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

// Leaves word for the UI thread. Never waits: false when there is no room.
static bool put_news(News n) {
    uint64_t put = atomic_load_explicit(&M.put, memory_order_relaxed);
    if (put - atomic_load_explicit(&M.taken, memory_order_acquire) >= NEWS) return false;
    M.news[put % NEWS] = n;
    atomic_store_explicit(&M.put, put + 1, memory_order_release);
    return true;
}

// Leaves word of a clip if there is any. False: there was no room.
static bool clip_tell(const Plan *p, Clip *c) {
    if (c->state != c->told && !put_news((News){ p->number, c->id, c->state })) return false;
    c->told = c->state;
    return true;
}

// Says what found no room before, as far as there is some now.
static void tell_rest(const Plan *p) {
    if (!atomic_load_explicit(&M.owes, memory_order_relaxed)) return;
    for (uint64_t i = 0; i < p->count; i++) if (!clip_tell(p, &p->clips[i])) return;
    atomic_store_explicit(&M.owes, false, memory_order_release);
}

// Says how the clip's sound is, once: again only when that changes.
static void voice_tell(const Voice *v, const Plan *p, Clip *c) {
    int64_t end = v->first + v->count;
    if (stale() || (!v->ended && v->count == 0)) return;
    // The file broke further on the last time: it is not known to be whole yet.
    if (!same_file(&v->file, &c->bad_file)) c->bad_to = 0;
    if (!v->state && c->state > FINE && !v->ended && end <= c->bad_to) return;
    c->state = v->state && !(v->state == SILENT && c->may_be_silent) ? v->state : FINE;
    if (c->state > FINE && v->d.any) { c->bad_to = end; c->bad_file = v->file; }
    if (!clip_tell(p, c)) atomic_store_explicit(&M.owes, true, memory_order_relaxed); // ring_write() publishes it
}

// Adds what the clip plays from sample `lo` to `hi` of the timeline to `sum`, which starts at `lo`.
static void voice_add(Voice *v, const Plan *p, Clip *c, int64_t lo, int64_t hi, double *sum) {
    unsigned __int128 off = (unsigned __int128)(uint64_t)(lo - c->start) * c->num;
    int64_t at = c->src + (int64_t)(off / c->den);
    uint64_t part = (uint64_t)(off % c->den), step = c->num / c->den, more = c->num % c->den;
    if (v->open && voice_replaced(v, c)) voice_close(v);
    if (!v->open) voice_open(v, c, at);
    int64_t last = c->src + (int64_t)((unsigned __int128)(uint64_t)(hi - 1 - c->start) * c->num / c->den);
    voice_read(v, c, last + 2 < c->src_end ? last + 2 : c->src_end);
    voice_tell(v, p, c);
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
        Clip *c = &p->clips[i];
        int64_t from = lo > c->start ? lo : c->start, to = hi < c->end ? hi : c->end;
        if (from < to) voice_add(&voices[i], p, c, from, to, sum + (from - lo) * 2);
        if (hi >= c->end) voice_close(&voices[i]);
    }
    for (int64_t i = 0; i < (hi - lo) * 2; i++) out[i] = limit(sum[i]);
    return hi - lo;
}

// Waits until the ring has room, or until something else is wanted: false.
static bool room_for(const Plan *p, uint32_t frames) {
    tell_rest(p);
    while (!stale() && ring_space() < frames) {
        tell_rest(p);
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
            atomic_store(&M.owes, false);
            voices = plan ? calloc(plan->count + 1, sizeof(Voice)) : NULL;
        }
        M.writing = atomic_load(&M.cue);
        int64_t at = M.from;
        pthread_mutex_unlock(&M.mu);
        if (quit) { plan_free(plan); free(voices); return NULL; }
        if (!plan || !voices) continue;
        ring_cue(M.writing);
        int64_t turn = -1;
        while (room_for(plan, BLOCK)) {
            int64_t n = mix(plan, voices, &turn, at, out);
            if (stale()) break;
            ring_write(out, (uint32_t)n);
            at += n;
        }
    }
}

// Starts a list of clips for a timeline of `duration` ticks. player_mix_cue() puts it to use. Returns its
// number, by which player_mix_news() names it.
uint64_t player_mix_plan(int64_t duration) {
    plan_free(M.making);
    M.making = calloc(1, sizeof(Plan));
    M.plans++;
    if (M.making) { M.making->number = M.plans; M.making->duration = duration; }
    return M.plans;
}

// Adds the clip that plays from sample `start` to `end` of the timeline. See `Clip`. `was_bad`: the UI thread
// still says that its sound can't be read, so it has to hear when that is over. Of any other it hears only
// when something is wrong.
void player_mix_add(const uint8_t *path, uint64_t len, int64_t start, int64_t end, int64_t src, int64_t src_end, uint64_t num, uint64_t den, float gain, uint64_t was_bad, uint64_t may_be_silent) {
    Plan *p = M.making;
    if (!p) return;
    uint64_t id = p->asked++;
    if (!path || den == 0 || start < 0 || end <= start || gain == 0.0f) return;
    if (p->count == p->room) {
        uint64_t room = p->room * 2 + 8;
        Clip *more = realloc(p->clips, room * sizeof(Clip));
        if (!more) return;
        p->clips = more;
        p->room = room;
    }
    char *own = strndup((const char *)path, len);
    if (own) p->clips[p->count++] = (Clip){ own, start, end, src, src_end, num, den, (double)gain, .id = id, .may_be_silent = may_be_silent != 0, .state = was_bad ? UNKNOWN : FINE, .told = was_bad ? UNKNOWN : FINE };
}

// The next thing that the thread said of a clip's sound: the plan, the clip's turn in it, and its state from
// the list above. 0: nothing new. For the UI thread, and never waits.
uint64_t player_mix_news(uint64_t *plan, uint64_t *clip, uint64_t *state) {
    uint64_t taken = atomic_load_explicit(&M.taken, memory_order_relaxed);
    if (taken == atomic_load_explicit(&M.put, memory_order_acquire)) return 0;
    const News *n = &M.news[taken % NEWS];
    *plan = n->plan;
    *clip = n->clip;
    *state = (uint64_t)n->state;
    atomic_store_explicit(&M.taken, taken + 1, memory_order_release);
    return 1;
}

// 1: the thread has more to say than there was room for.
uint64_t player_mix_owes(void) { return atomic_load_explicit(&M.owes, memory_order_acquire); }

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
    atomic_store(&M.put, 0);
    atomic_store(&M.taken, 0);
    atomic_store(&M.owes, false);
}
