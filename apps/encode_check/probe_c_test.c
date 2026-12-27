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

    printf("probe_c_test: PASS\n");
    return 0;
}
