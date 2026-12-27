// Standalone C23 regression test for `apps/encode_check/probe.c`
// (compiled with -fsanitize=address,undefined).
#include "probe.c"

#define CHECK(cond) do { \
    if (!(cond)) { \
        fprintf(stderr, "FAIL %s:%d: %s\n", __FILE__, __LINE__, #cond); \
        return 1; \
    } \
} while (0)

int main(void) {
    // 1. Multiple packets all lacking valid PTS must yield 0/0, never INT64_MAX sentinel.
    PtsStepStats s;
    pts_step_init(&s);
    pts_step_record(&s, AV_NOPTS_VALUE);
    pts_step_record(&s, AV_NOPTS_VALUE);
    pts_step_record(&s, AV_NOPTS_VALUE);
    int64_t mn = -1, mx = -1;
    pts_step_finish(&s, &mn, &mx);
    CHECK(s.pkt_count == 3);
    CHECK(!s.have_step);
    CHECK(mn == 0 && mx == 0);

    // 2. Packets with alternating AV_NOPTS_VALUE (no consecutive valid pair) also yield 0/0.
    pts_step_init(&s);
    pts_step_record(&s, 100);
    pts_step_record(&s, AV_NOPTS_VALUE);
    pts_step_record(&s, 200);
    pts_step_finish(&s, &mn, &mx);
    CHECK(!s.have_step);
    CHECK(mn == 0 && mx == 0);

    // 3. All-negative PTS steps must preserve the negative maximum instead of clamping to 0.
    pts_step_init(&s);
    pts_step_record(&s, 100);
    pts_step_record(&s, 90);
    pts_step_record(&s, 70);
    pts_step_finish(&s, &mn, &mx);
    CHECK(s.have_step);
    CHECK(mn == -20 && mx == -10);

    // 4. Positive constant steps behave normally.
    pts_step_init(&s);
    pts_step_record(&s, 0);
    pts_step_record(&s, 512);
    pts_step_record(&s, 1024);
    pts_step_finish(&s, &mn, &mx);
    CHECK(s.have_step);
    CHECK(mn == 512 && mx == 512);

    // 5. Single packet yields 0/0.
    pts_step_init(&s);
    pts_step_record(&s, 42);
    pts_step_finish(&s, &mn, &mx);
    CHECK(!s.have_step);
    CHECK(mn == 0 && mx == 0);

    // 6. Extreme PTS jumps that would overflow signed int64 subtraction must not trigger UB.
    pts_step_init(&s);
    pts_step_record(&s, INT64_MAX);
    pts_step_record(&s, -2);
    pts_step_finish(&s, &mn, &mx);
    CHECK(!s.have_step);
    CHECK(mn == 0 && mx == 0);

    pts_step_init(&s);
    pts_step_record(&s, INT64_MIN + 1);
    pts_step_record(&s, 5);
    pts_step_finish(&s, &mn, &mx);
    CHECK(!s.have_step);
    CHECK(mn == 0 && mx == 0);

    // 7. ts_to_ticks_checked and probe_frame_ticks reject AV_NOPTS_VALUE, invalid time bases, and overflow.
    int64_t ticks = 999;
    CHECK(!ts_to_ticks_checked(AV_NOPTS_VALUE, (AVRational){1, 30}, &ticks));
    CHECK(!ts_to_ticks_checked(AV_NOPTS_VALUE, (AVRational){1, 90000}, &ticks));
    CHECK(!ts_to_ticks_checked(10, (AVRational){0, 30}, &ticks));
    CHECK(!ts_to_ticks_checked(10, (AVRational){-1, 30}, &ticks));
    CHECK(!ts_to_ticks_checked(10, (AVRational){1, 0}, &ticks));
    CHECK(!ts_to_ticks_checked(INT64_MAX, (AVRational){1, 1}, &ticks));
    CHECK(ts_to_ticks_checked(30, (AVRational){1, 30}, &ticks) && ticks == TICKS_PER_SECOND);

    AVFrame *f = av_frame_alloc();
    CHECK(f != NULL);
    f->best_effort_timestamp = AV_NOPTS_VALUE;
    f->pts = AV_NOPTS_VALUE;
    CHECK(!probe_frame_ticks(f, (AVRational){1, 30}, &ticks));
    f->pts = 15;
    CHECK(probe_frame_ticks(f, (AVRational){1, 30}, &ticks) && ticks == TICKS_PER_SECOND / 2);
    av_frame_free(&f);

    printf("probe_c_test: PASS\n");
    return 0;
}
