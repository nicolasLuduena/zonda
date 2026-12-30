/* ASan/UBSan/TSan unit tests for `apps/render/wgpu_callbacks.c`. */
#include <assert.h>
#include <pthread.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#include "wgpu_callbacks.c"

static void test_adapter_device_map_callbacks(void) {
    RenderAdapterResult ar = {0};
    RenderWgpuStringView ok_msg = { "ok", 2 };
    render_wgpu_on_adapter(1u, UINT64_C(0x123456789abcdef0), ok_msg, &ar, NULL);
    assert(render_wgpu_result_done(&ar) == 1u);
    assert(ar.status == 1u);
    assert(ar.adapter == UINT64_C(0x123456789abcdef0));

    RenderAdapterResult ar_fail = {0};
    render_wgpu_on_adapter(3u, UINT64_C(0xdeadbeef), ok_msg, &ar_fail, NULL);
    assert(render_wgpu_result_done(&ar_fail) == 1u);
    assert(ar_fail.status == 3u);
    assert(ar_fail.adapter == 0u);

    /* Null userdata1 must be a safe no-op for all callbacks. */
    render_wgpu_on_adapter(1u, 1u, ok_msg, NULL, NULL);
    render_wgpu_on_device(1u, 1u, ok_msg, NULL, NULL);
    render_wgpu_on_lost(NULL, 2u, ok_msg, NULL, NULL);
    render_wgpu_on_error(NULL, 2u, ok_msg, NULL, NULL);
    render_wgpu_on_scope(1u, 2u, ok_msg, NULL, NULL);
    render_wgpu_on_map(1u, ok_msg, NULL, NULL);
    assert(render_wgpu_result_done(NULL) == 0u);
    assert(render_wgpu_is_lost(NULL) == 0u);

    RenderDeviceResult dr = {0};
    render_wgpu_on_device(1u, UINT64_C(0xfeedfacecafebeef), ok_msg, &dr, NULL);
    assert(render_wgpu_result_done(&dr) == 1u);
    assert(dr.status == 1u);
    assert(dr.device == UINT64_C(0xfeedfacecafebeef));

    RenderDeviceResult dr_fail = {0};
    render_wgpu_on_device(4u, UINT64_C(0xfeedface), ok_msg, &dr_fail, NULL);
    assert(render_wgpu_result_done(&dr_fail) == 1u);
    assert(dr_fail.status == 4u);
    assert(dr_fail.device == 0u);

    RenderMapResult mr = {0};
    render_wgpu_on_map(1u, ok_msg, &mr, NULL);
    assert(render_wgpu_result_done(&mr) == 1u);
    assert(mr.status == 1u);
}

static void test_scope_truncation_strlen_and_first_error(void) {
    /* 1. No-error scope increments done and leaves message untouched. */
    RenderScopeResult sr = {0};
    uint8_t buf[16];
    memset(buf, 0xaa, sizeof(buf));
    RenderScopeMessage msg = { buf, sizeof(buf), 0u };
    RenderWgpuStringView ignored = { "ignored", 7u };
    render_wgpu_on_scope(1u, 1u, ignored, &sr, &msg);
    assert(render_wgpu_result_done(&sr) == 1u);
    assert(sr.had_error == 0u);
    assert(sr.err_type == 0u);
    assert(msg.len == 0u);

    /* 2. Truncation when message.len > cap (zero buffer overrun). */
    const char *long_err = "validation error exceeding small buffer capacity";
    RenderWgpuStringView long_view = { long_err, strlen(long_err) };
    render_wgpu_on_scope(1u, 2u, long_view, &sr, &msg);
    assert(render_wgpu_result_done(&sr) == 2u);
    assert(sr.had_error == 1u);
    assert(sr.err_type == 2u);
    assert(msg.len == sizeof(buf));
    assert(memcmp(buf, long_err, sizeof(buf)) == 0);

    /* 3. Subsequent error preserves the first captured message. */
    RenderWgpuStringView second_view = { "second error", 12u };
    render_wgpu_on_scope(1u, 3u, second_view, &sr, &msg);
    assert(render_wgpu_result_done(&sr) == 3u);
    assert(msg.len == sizeof(buf));
    assert(memcmp(buf, long_err, sizeof(buf)) == 0);

    /* 4. WGPU_STRLEN (SIZE_MAX) stops safely at NUL without reading past end. */
    RenderScopeResult sr2 = {0};
    uint8_t buf2[32];
    memset(buf2, 0x55, sizeof(buf2));
    RenderScopeMessage msg2 = { buf2, sizeof(buf2), 0u };
    RenderWgpuStringView strlen_view = { "short nul msg", SIZE_MAX };
    render_wgpu_on_scope(1u, 2u, strlen_view, &sr2, &msg2);
    assert(render_wgpu_result_done(&sr2) == 1u);
    assert(sr2.had_error == 1u);
    assert(msg2.len == 13u);
    assert(memcmp(buf2, "short nul msg", 13u) == 0);

    /* 5. Null message.data and zero-cap buffer are safe no-ops for message copy. */
    RenderScopeResult sr3 = {0};
    RenderScopeMessage zero_msg = { buf2, 0u, 0u };
    RenderWgpuStringView null_view = { NULL, 10u };
    render_wgpu_on_scope(2u, 1u, null_view, &sr3, &zero_msg);
    assert(render_wgpu_result_done(&sr3) == 1u);
    assert(sr3.had_error == 1u);
    assert(zero_msg.len == 0u);
}

typedef struct LostThreadCtx {
    RenderLostFlag lost;
    RenderAdapterResult adapter;
} LostThreadCtx;

static void *spontaneous_worker(void *arg) {
    LostThreadCtx *ctx = (LostThreadCtx *)arg;
    RenderWgpuStringView lost_msg = { "device lost", 11u };
    RenderWgpuStringView ok_msg = { "", 0u };
    render_wgpu_on_adapter(1u, UINT64_C(0x4242), ok_msg, &ctx->adapter, NULL);
    render_wgpu_on_lost(NULL, 3u, lost_msg, &ctx->lost, NULL);
    return NULL;
}

static void test_cross_thread_release_acquire(void) {
    LostThreadCtx ctx = {0};
    pthread_t tid;
    int rc = pthread_create(&tid, NULL, spontaneous_worker, &ctx);
    assert(rc == 0);

    while (render_wgpu_result_done(&ctx.adapter) == 0u) {
    }
    assert(ctx.adapter.status == 1u);
    assert(ctx.adapter.adapter == UINT64_C(0x4242));

    while (render_wgpu_is_lost(&ctx.lost) == 0u) {
    }
    assert(ctx.lost.reason == 3u);

    rc = pthread_join(tid, NULL);
    assert(rc == 0);
}

int main(void) {
    test_adapter_device_map_callbacks();
    test_scope_truncation_strlen_and_first_error();
    test_cross_thread_release_acquire();
    printf("wgpu_callbacks_c_test: ok\n");
    return 0;
}
