// The part of player_c_test.c about pictures that are packed for the GPU (pack.c). It is included there, after
// the declarations and the fake buffers that it uses.
#pragma once

// As a film does each refresh: makes the buffers that the lanes ask for.
static int serve_buffers(void) {
    int made = 0;
    for (uint64_t bytes; (bytes = player_film_pack_wants()) > 0; made++) player_film_pack_add(fake_buffer(bytes), bytes);
    return made;
}

// Whether the packed picture taken last on `lane` is the one `player_film_copy` gives, row for row.
static bool packed_as_copied(uint64_t lane, uint64_t buffer, uint64_t ys, uint64_t uvs) {
    uint64_t w = 0, h = 0, bt601 = 0, full = 0;
    if (player_film_facts(lane, &w, &h, &bt601, &full) != 1) return false;
    size_t cw = (size_t)((w + 1) / 2), ch = (size_t)((h + 1) / 2);
    uint8_t *y = malloc(w * h), *u = malloc(cw * ch), *v = malloc(cw * ch);
    bool ok = y && u && v && player_film_copy(lane, y, w * h, u, cw * ch, v, cw * ch) == 1;
    const FakeBuffer *b = (const FakeBuffer *)(uintptr_t)buffer;
    ok = ok && ys % 256 == 0 && uvs % 256 == 0 && ys >= w && uvs >= cw && b->size >= ys * h + 2 * uvs * ch;
    const uint8_t *to = b->bytes;
    for (size_t r = 0; ok && r < h; r++) ok = memcmp(to + r * ys, y + r * w, w) == 0;
    for (size_t r = 0; ok && r < ch; r++) {
        ok = memcmp(to + h * ys + r * uvs, u + r * cw, cw) == 0 &&
             memcmp(to + h * ys + ch * uvs + r * uvs, v + r * cw, cw) == 0;
    }
    free(y); free(u); free(v);
    return ok;
}

// Pictures of a film are packed for the GPU on their lane's thread. Whoever takes one that isn't yet gets
// told so, and nothing is written to a buffer that the GPU still reads or that is gone.
static int test_packed_pictures(const char *fixtures_dir) {
    char v2[512], rot[512];
    snprintf(v2, sizeof(v2), "%s/p5_av_sample.mp4", fixtures_dir);
    snprintf(rot, sizeof(rot), "%s/media_rot90.mp4", fixtures_dir);
    uint64_t buffer = 0, ys = 0, uvs = 0;

    // Without a GPU nothing is packed and nothing asked for.
    player_film_lane_start(1, (const uint8_t *)v2, strlen(v2), 0, TICKS);
    player_lane_wait(1, 10000000000ULL);
    CHECK(player_lane_next(1, NULL) == 1);
    CHECK(player_film_pack_wants() == 0);
    player_lane_take(1);
    CHECK(player_film_packed(1, &buffer, &ys, &uvs) == 0);

    // While the UI thread has the GPU, pictures are decoded but not packed. After that they are, unasked.
    player_film_gpu(1);
    uint64_t writes = atomic_load(&g_writes), until = zonda_mono_ns() + 300000000ULL;
    player_film_hold(300000000ULL);
    player_film_lane_start(1, (const uint8_t *)v2, strlen(v2), 0, TICKS);
    player_lane_wait(1, 10000000000ULL);
    CHECK(player_lane_next(1, NULL) == 1);
    serve_buffers();
    usleep(20000);
    uint64_t early = atomic_load(&g_writes);
    if (zonda_mono_ns() < until) CHECK(early == writes);
    for (int i = 0; i < 1000 && atomic_load(&g_writes) == writes; i++) { serve_buffers(); usleep(5000); }
    CHECK(zonda_mono_ns() >= until);
    CHECK(atomic_load(&g_writes) > writes);

    int packed = 0;
    for (int round = 0; round < 3; round++) {
        player_film_gpu(1);
        player_film_lane_start(1, (const uint8_t *)v2, strlen(v2), 0, TICKS);
        player_film_lane_start(2, (const uint8_t *)rot, strlen(rot), 0, TICKS);
        for (int refresh = 0; refresh < 60; refresh++) {
            serve_buffers();
            usleep(2000);
            for (uint64_t lane = 1; lane <= 2; lane++) {
                if (player_lane_next(lane, NULL) != 1) continue;
                player_lane_take(lane);
                if (player_film_packed(lane, &buffer, &ys, &uvs) != 1) continue;
                CHECK(packed_as_copied(lane, buffer, ys, uvs));
                packed++;
                // The GPU still has to read it: whatever the lane does now must leave it alone.
                if (refresh % 7 == 3) player_film_lane_start(lane, (const uint8_t *)v2, strlen(v2), 0, TICKS);
            }
            if (refresh % 2) player_film_submitted();
        }
        CHECK(atomic_load(&g_buffers) > 0 && atomic_load(&g_buffers) <= 16);
        // The GPU goes while the lanes are at work: no buffer outlives it, and none is written to.
        player_film_lane_start(1, (const uint8_t *)v2, strlen(v2), 0, TICKS);
        player_film_gpu(0);
        CHECK(atomic_load(&g_buffers) == 0);
        CHECK(player_film_packed(1, &buffer, &ys, &uvs) == 0);
    }
    CHECK(packed > 30);
    player_decode_close();
    player_film_gpu(0);
    CHECK(atomic_load(&g_buffers) == 0);
    return 0;
}

// Gives the lane time to pack what it wants to, and tells how much it wrote.
static uint64_t writes_in(int ms) {
    uint64_t before = atomic_load(&g_writes);
    for (int i = 0; i < ms; i++) { serve_buffers(); usleep(1000); }
    return atomic_load(&g_writes) - before;
}

// A file whose pictures all have the same planes: one frame that VP9 shows twelve times.
static int test_one_frame_many_times(const char *fixtures_dir) {
    char path[512];
    snprintf(path, sizeof(path), "%s/vp9_one_frame_twelve_times.webm", fixtures_dir);
    uint64_t buffer = 0, ys = 0, uvs = 0;
    int packed = 0;
    player_film_gpu(1);
    player_film_lane_start(1, (const uint8_t *)path, strlen(path), 0, TICKS);
    for (int n = 0; n < 12; n++) {
        player_lane_wait(1, 10000000000ULL);
        CHECK(player_lane_next(1, NULL) == 1);
        CHECK(writes_in(30) <= 2);  // those that come next, once each
        CHECK(writes_in(30) == 0);
        CHECK(atomic_load(&g_buffers) <= 4);
        player_lane_take(1);
        if (player_film_packed(1, &buffer, &ys, &uvs) == 1) { CHECK(packed_as_copied(1, buffer, ys, uvs)); packed++; }
        player_film_submitted();
    }
    CHECK(packed == 12);
    player_decode_close();
    player_film_gpu(0);
    CHECK(atomic_load(&g_buffers) == 0);
    return 0;
}

// Which buffers there are: no more than the limit, for the smallest picture first, and small ones make room.
static int test_pack_limits(const char *fixtures_dir) {
    char small[512], big[512];
    snprintf(small, sizeof(small), "%s/p5_av_sample.mp4", fixtures_dir);
    snprintf(big, sizeof(big), "%s/v1_bt709_quads.mp4", fixtures_dir);
    const uint64_t huge = 100ULL << 20, small_bytes = 256 * 64 + 2 * 256 * 32, big_bytes = 256 * 96 + 2 * 256 * 48;
    player_film_gpu(1);
    for (int i = 0; i < 5; i++) player_film_pack_add(fake_buffer(huge), huge);
    CHECK(atomic_load(&g_buffers) == 2);
    player_film_pack_add(fake_buffer(16), UINT64_MAX);
    CHECK(atomic_load(&g_buffers) == 2);
    player_film_gpu(0);
    CHECK(atomic_load(&g_buffers) == 0);

    // Every place is taken by one that is too small for anything.
    player_film_gpu(1);
    for (int i = 0; i < 70; i++) player_film_pack_add(fake_buffer(16), 16);
    CHECK(atomic_load(&g_buffers) == 64);
    player_film_lane_start(1, (const uint8_t *)big, strlen(big), 0, TICKS);
    player_film_lane_start(2, (const uint8_t *)small, strlen(small), 0, TICKS);
    for (uint64_t lane = 1; lane <= 2; lane++) { player_lane_wait(lane, 10000000000ULL); CHECK(player_lane_next(lane, NULL) == 1); }
    usleep(200000);
    CHECK(player_film_pack_wants() == small_bytes);
    CHECK(atomic_load(&g_buffers) == 63);
    player_film_pack_add(fake_buffer(small_bytes), small_bytes);
    usleep(200000);
    CHECK(player_film_pack_wants() == big_bytes);

    player_film_gpu(0);

    // Pictures that are taken but not drawn keep no buffer, though nothing is ever submitted.
    player_film_gpu(1);
    player_film_lane_start(1, NULL, 0, 0, 0);
    player_film_lane_start(2, (const uint8_t *)small, strlen(small), 0, TICKS);
    int taken = 0;
    for (; taken < 20; taken++) {
        player_lane_wait(2, 10000000000ULL);
        if (player_lane_next(2, NULL) != 1) break;
        writes_in(10);
        player_lane_take(2);
    }
    CHECK(taken >= 8);
    CHECK(atomic_load(&g_buffers) <= 4);
    player_decode_close();
    player_film_gpu(0);
    CHECK(atomic_load(&g_buffers) == 0);
    return 0;
}
