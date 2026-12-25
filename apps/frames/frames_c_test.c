// Standalone C23 test for the time arithmetic of `frames.c`, which must refuse and round like
// `pkg/time/ticks.blood` (compile with -fsanitize=address,undefined).
#include "frames.c"

#define CHECK(cond) do { \
    if (!(cond)) { \
        fprintf(stderr, "FAIL %s:%d: %s\n", __FILE__, __LINE__, #cond); \
        return 1; \
    } \
} while (0)

int main(void) {
    int64_t ticks = 0;
    CHECK(ticks_from_time_base(1000, 1, 1000, &ticks) == FRAMES_OK);
    CHECK(ticks == TICKS_PER_SECOND);
    CHECK(ticks_from_time_base(-1, 1, 2, &ticks) == FRAMES_OK);
    CHECK(ticks == -TICKS_PER_SECOND / 2);
    CHECK(ticks_from_time_base(1, 1, 0, &ticks) == FRAMES_ERR_TIME_ZERO_DEN);
    CHECK(ticks_from_time_base(1, 0, 1, &ticks) == FRAMES_ERR_TIME_ZERO_DEN);
    CHECK(ticks_from_time_base(1, -1, 1, &ticks) == FRAMES_ERR_TIME_ZERO_DEN);
    CHECK(ticks_from_time_base(1, 1, -1, &ticks) == FRAMES_ERR_TIME_ZERO_DEN);
    CHECK(ticks_from_time_base(INT64_MAX, 1, 1, &ticks) == FRAMES_ERR_TIME_OVERFLOW);
    printf("frames_c_test: PASS\n");
    return 0;
}
