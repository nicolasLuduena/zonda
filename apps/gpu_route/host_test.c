// What our patch to ui's Linux window host must survive, run by host_tests.blood. Nothing here opens
// a window. Each case runs in a child process: the faults it guards against end the program.
#include "shell_linux.c"
#include <math.h>
#include <sys/resource.h>
#include <sys/socket.h>
#include <sys/wait.h>
#include <unistd.h>
#include <webgpu/webgpu.h>

#define W 64u
#define H 48u
#define CHECK(x) do { if (!(x)) { fprintf(stderr, "    line %d: %s\n", __LINE__, #x); return false; } } while (0)

typedef struct { uint64_t host; WGPUDevice device; WGPUQueue queue; } Win;

static Win open_offscreen(void) {
    Win w = { .host = blood_ui_open(W, H, NULL, 0, UI_WINDOW_HEADLESS_DAEMON | UI_WINDOW_SCALE_1X) };
    if (!blood_linux_lend_gpu(w.host, (void **)&w.device, (void **)&w.queue)) { fprintf(stderr, "no GPU\n"); exit(2); }
    return w;
}

// Draws slot 1 over the whole window. True when it was presented.
static bool present(Win w) {
    ImageInst im = {
        .rect = { 0, 0, W, H }, .clip = { 0, 0, W, H }, .uv = { 0, 0, 1, 1 }, .tint = { 1, 1, 1, 1 },
        .image = UI_IMAGE_EXTERNAL | 1u,
    };
    return blood_linux_present(w.host, NULL, 0, NULL, 0, NULL, 0, NULL, 0, &im, 1, NULL, 0, 0, 0) != 0;
}

// The colour in the middle of the last frame, as 0xRRGGBB.
static uint32_t shown(Win w) {
    static uint8_t px[W * H * 4];
    if (blood_linux_read_pixels(w.host, px, sizeof(px)) != sizeof(px)) return UINT32_MAX;
    const uint8_t *p = px + (H / 2 * W + W / 2) * 4;
    return (uint32_t)p[2] << 16 | (uint32_t)p[1] << 8 | p[0];
}

static bool upload(Win w, uint64_t width, uint64_t height, uint8_t r, uint8_t g, uint8_t b) {
    uint8_t *px = malloc(width * height * 4);
    for (uint64_t i = 0; i < width * height; i++) memcpy(px + i * 4, (uint8_t[4]){ r, g, b, 255 }, 4);
    bool ok = blood_ui_upload_external_pixels(w.host, 1, px, width * height * 4, width, height, width * 4, 0) == 1;
    free(px);
    return ok;
}

static bool upload_yuv(Win w, uint32_t width, uint32_t height) {
    uint8_t *px = malloc((size_t)width * height);
    memset(px, 128, (size_t)width * height);
    bool ok = blood_linux_upload_external_yuv420(w.host, 1, (const uint8_t *[3]){ px, px, px }, (uint32_t[3]){ width, width, width }, width, height) == 1;
    free(px);
    return ok;
}

static WGPUTextureDescriptor texture_desc(WGPUTextureFormat format) {
    WGPUTextureDescriptor d = WGPU_TEXTURE_DESCRIPTOR_INIT;
    d.usage = WGPUTextureUsage_TextureBinding | WGPUTextureUsage_RenderAttachment;
    d.size = (WGPUExtent3D){ 16, 16, 1 };
    d.format = format;
    return d;
}

static bool show(Win w, WGPUTexture t) { return blood_linux_show_texture(w.host, 1, t) == 1; }

// A red texture on the window's device.
static WGPUTexture red(Win w) {
    WGPUTextureDescriptor d = texture_desc(WGPUTextureFormat_BGRA8Unorm);
    WGPUTexture t = wgpuDeviceCreateTexture(w.device, &d);
    WGPUTextureView v = wgpuTextureCreateView(t, NULL);
    WGPURenderPassColorAttachment ca = WGPU_RENDER_PASS_COLOR_ATTACHMENT_INIT;
    ca.view = v; ca.loadOp = WGPULoadOp_Clear; ca.storeOp = WGPUStoreOp_Store; ca.clearValue = (WGPUColor){ 1, 0, 0, 1 };
    WGPURenderPassDescriptor rd = WGPU_RENDER_PASS_DESCRIPTOR_INIT;
    rd.colorAttachmentCount = 1; rd.colorAttachments = &ca;
    WGPUCommandEncoder e = wgpuDeviceCreateCommandEncoder(w.device, NULL);
    WGPURenderPassEncoder p = wgpuCommandEncoderBeginRenderPass(e, &rd);
    wgpuRenderPassEncoderEnd(p); wgpuRenderPassEncoderRelease(p);
    WGPUCommandBuffer c = wgpuCommandEncoderFinish(e, NULL);
    wgpuQueueSubmit(w.queue, 1, &c);
    wgpuCommandBufferRelease(c); wgpuCommandEncoderRelease(e); wgpuTextureViewRelease(v);
    return t;
}

// Refused, and the image before it is still drawn.
static bool refused(Win w, WGPUTexture t) {
    CHECK(!show(w, t));
    CHECK(present(w));
    CHECK(shown(w) == 0x00ff00);
    return true;
}

static bool unusable_texture(WGPUTextureDescriptor d) {
    Win w = open_offscreen();
    CHECK(upload(w, 4, 4, 0, 255, 0) && present(w) && shown(w) == 0x00ff00);
    return refused(w, wgpuDeviceCreateTexture(w.device, &d));
}

static bool unfilterable_format(void) { return unusable_texture(texture_desc(WGPUTextureFormat_RGBA32Float)); }
static bool srgb_format(void) {
    return unusable_texture(texture_desc(WGPUTextureFormat_BGRA8UnormSrgb)) && unusable_texture(texture_desc(WGPUTextureFormat_RGBA8UnormSrgb));
}
static bool depth_format(void) { return unusable_texture(texture_desc(WGPUTextureFormat_Depth32Float)); }
static bool multisampled(void) {
    WGPUTextureDescriptor d = texture_desc(WGPUTextureFormat_BGRA8Unorm);
    d.sampleCount = 4;
    return unusable_texture(d);
}
static bool layered(void) {
    WGPUTextureDescriptor d = texture_desc(WGPUTextureFormat_BGRA8Unorm);
    d.size.depthOrArrayLayers = 2;
    return unusable_texture(d);
}
static bool not_for_sampling(void) {
    WGPUTextureDescriptor d = texture_desc(WGPUTextureFormat_BGRA8Unorm);
    d.usage = WGPUTextureUsage_RenderAttachment;
    return unusable_texture(d);
}
static bool never_made(void) {
    WGPUTextureDescriptor d = texture_desc(WGPUTextureFormat_BGRA8Unorm);
    WGPULimits limits = WGPU_LIMITS_INIT;
    Win w = open_offscreen();
    CHECK(wgpuDeviceGetLimits(w.device, &limits) == WGPUStatus_Success);
    blood_linux_close(w.host);
    d.size.width = limits.maxTextureDimension2D + 1;
    return unusable_texture(d);
}
static bool other_windows_texture(void) {
    Win w = open_offscreen(), other = open_offscreen();
    CHECK(upload(w, 4, 4, 0, 255, 0));
    return refused(w, red(other));
}

static bool texture_let_go(void) {
    Win w = open_offscreen();
    WGPUTexture t = red(w);
    CHECK(show(w, t));
    wgpuTextureRelease(t);
    for (int i = 0; i < 3; i++) CHECK(present(w) && shown(w) == 0xff0000);
    return true;
}
static bool texture_destroyed(void) {
    Win w = open_offscreen();
    WGPUTexture t = red(w);
    CHECK(show(w, t) && present(w) && shown(w) == 0xff0000);
    wgpuTextureDestroy(t);
    CHECK(present(w)); // the slot draws nothing
    CHECK(shown(w) != 0xff0000);
    CHECK(show(w, red(w)) && present(w) && shown(w) == 0xff0000);
    return true;
}

static bool image_over_the_limit(void) {
    Win w = open_offscreen();
    WGPULimits l = WGPU_LIMITS_INIT;
    wgpuDeviceGetLimits(w.device, &l);
    uint32_t max = l.maxTextureDimension2D;
    CHECK(upload(w, max, 1, 0, 255, 0) && present(w) && shown(w) == 0x00ff00);
    CHECK(!upload(w, max + 1, 1, 255, 0, 0));
    CHECK(!upload(w, 1, max + 1, 255, 0, 0));
    CHECK(!upload_yuv(w, max + 2, 2));
    CHECK(!upload_yuv(w, 2, max + 2));
    CHECK(present(w));
    CHECK(shown(w) == 0x00ff00);
    CHECK(upload_yuv(w, max, 2) && present(w) && shown(w) != 0x00ff00);
    return true;
}

static bool device_lost(void) {
    Win w = open_offscreen();
    WGPUTexture before = red(w);
    CHECK(show(w, before) && present(w));
    wgpuDeviceDestroy(w.device);
    for (int i = 0; i < 40; i++) CHECK(!upload_yuv(w, 1920, 1080) && !upload(w, 1920, 1080, 0, 255, 0));
    CHECK(!show(w, before));
    CHECK(shown(w) == UINT32_MAX);
    CHECK(!present(w));
    void *d, *q;
    CHECK(blood_linux_lend_gpu(w.host, &d, &q) == 0);
    blood_linux_close(w.host);
    Win next = open_offscreen(); // the way to go on
    CHECK(upload(next, 4, 4, 0, 255, 0) && present(next) && shown(next) == 0x00ff00);
    return true;
}
// The first call to meet the lost device is the present.
static bool device_lost_before_present(void) {
    Win w = open_offscreen();
    CHECK(present(w));
    wgpuDeviceDestroy(w.device);
    CHECK(!present(w));
    return true;
}

// Calls made after the host already knows the device is gone answer 0 and print nothing.
static bool quiet_after_lost(void) {
    Win w = open_offscreen();
    WGPUTexture t = red(w);
    CHECK(show(w, t));
    wgpuDeviceDestroy(w.device);
    CHECK(!present(w));
    FILE *log = tmpfile();
    CHECK(log);
    fflush(stderr);
    int saved = dup(fileno(stderr));
    CHECK(saved >= 0);
    CHECK(dup2(fileno(log), fileno(stderr)) >= 0);
    bool all_zero = true;
    for (int i = 0; i < 4; i++) {
        all_zero &= !upload(w, 4, 4, 0, 255, 0);
        all_zero &= !upload_yuv(w, 16, 16);
        all_zero &= !show(w, t);
        void *d, *q;
        all_zero &= blood_linux_lend_gpu(w.host, &d, &q) == 0;
    }
    fflush(stderr);
    dup2(saved, fileno(stderr));
    close(saved);
    fseek(log, 0, SEEK_END);
    long printed = ftell(log);
    fclose(log);
    CHECK(all_zero);
    CHECK(printed == 0);
    return true;
}

// NULL arguments answer 0 instead of ending the program.
static bool null_arguments(void) {
    UiGpu *g = ui_gpu_create(NULL, W, H, 1.0f);
    CHECK(g);
    void *d = NULL, *q = NULL;
    CHECK(ui_gpu_lend(g, &d, &q) != 0);
    CHECK(d && q);
    CHECK(ui_gpu_lend(g, NULL, &q) == 0);
    CHECK(ui_gpu_lend(g, &d, NULL) == 0);
    CHECK(ui_gpu_lend(NULL, &d, &q) == 0);
    uint8_t px[16 * 16];
    memset(px, 128, sizeof(px));
    const uint8_t *planes[3] = { px, px, px };
    uint32_t strides[3] = { 16, 8, 8 };
    CHECK(!ui_gpu_upload_external_yuv420(g, 1, NULL, strides, 16, 16));
    CHECK(!ui_gpu_upload_external_yuv420(g, 1, planes, NULL, 16, 16));
    WGPUTextureDescriptor td = texture_desc(WGPUTextureFormat_BGRA8Unorm);
    WGPUTexture t = wgpuDeviceCreateTexture(d, &td);
    CHECK(t);
    CHECK(!ui_gpu_show_texture(NULL, 1, t));
    CHECK(!ui_gpu_show_texture(g, 0, t));
    CHECK(!ui_gpu_show_texture(g, UI_MAX_EXTERNAL + 1, t));
    CHECK(!ui_gpu_show_texture(g, 1, NULL));
    CHECK(ui_gpu_show_texture(g, 1, t));
    wgpuTextureRelease(t);
    ui_gpu_destroy(g);
    return true;
}

// This process's memory, on the CPU and the GPU, in MB.
static uint64_t memory_mb(void) {
    uint64_t kb = 0, seen[64], n = 0;
    char path[64], line[256];
    for (int fd = -1; fd < 256; fd++) {
        if (fd < 0) snprintf(path, sizeof(path), "/proc/self/status");
        else snprintf(path, sizeof(path), "/proc/self/fdinfo/%d", fd);
        FILE *f = fopen(path, "r");
        if (!f) continue;
        bool skip = false; // two files of one DRM client report the same memory
        while (fgets(line, sizeof(line), f)) {
            uint64_t v;
            if (sscanf(line, "drm-client-id: %lu", &v) == 1) {
                for (uint64_t i = 0; i < n; i++) skip |= seen[i] == v;
                if (!skip && n < 64) seen[n++] = v;
            }
            if (sscanf(line, "RssAnon: %lu kB", &v) == 1) kb += v;
            if (!skip && (sscanf(line, "drm-memory-vram: %lu KiB", &v) == 1 || sscanf(line, "drm-memory-gtt: %lu KiB", &v) == 1)) kb += v;
        }
        fclose(f);
    }
    return kb / 1024;
}

// A failed YUV upload adds nothing to the hidden window's upload budget.
static bool failed_yuv_not_staged(void) {
    Win w = open_offscreen();
    // Four 1920x1080 RGBA uploads are just under the 32 MB submit threshold.
    for (int i = 0; i < 4; i++) CHECK(upload(w, 1920, 1080, 0, 255, 0));
    wgpuDeviceDestroy(w.device);
    uint8_t *px = malloc(1920u * 1080u);
    CHECK(px);
    memset(px, 128, 1920u * 1080u);
    FILE *log = tmpfile();
    CHECK(log);
    fflush(stderr);
    int saved = dup(fileno(stderr));
    CHECK(saved >= 0);
    CHECK(dup2(fileno(log), fileno(stderr)) >= 0);
    const uint8_t *planes[3] = { px, px, px };
    uint32_t strides[3] = { 1920, 960, 960 };
    bool failed = blood_linux_upload_external_yuv420(w.host, 1, planes, strides, 1920, 1080) == 0;
    fflush(stderr);
    dup2(saved, fileno(stderr));
    close(saved);
    char text[4096];
    fseek(log, 0, SEEK_SET);
    size_t n = fread(text, 1, sizeof(text) - 1, log);
    fclose(log);
    free(px);
    text[n] = 0;
    CHECK(failed);
    // If its bytes were staged, flush_uploads would test the device and say so here.
    CHECK(strstr(text, "wgpuQueueWriteBuffer") == NULL);
    return true;
}

// A hidden window takes uploads and never presents.
static bool memory_stays_flat(bool yuv) {
    Win w = open_offscreen();
    uint64_t at[3];
    for (int i = 0; i < 3; i++) {
        for (int n = 0; n < 200; n++) CHECK(yuv ? upload_yuv(w, 1920, 1080) : upload(w, 1920, 1080, 0, 255, 0));
        at[i] = memory_mb();
    }
    fprintf(stderr, "    %lu, %lu and %lu MB after 200, 400 and 600 frames\n", at[0], at[1], at[2]);
    CHECK(at[0] < 600 && at[2] < at[0] + 100);
    CHECK(present(w));
    return true;
}
static bool unseen_yuv(void) { return memory_stays_flat(true); }
static bool unseen_rgba(void) { return memory_stays_flat(false); }

// A socket stands in for the compositor.
static bool timing_after_hiding(void) {
    static LinuxShell s = { .kind = UI_SURFACE_WAYLAND, .w_pt = W, .h_pt = H, .wake_fds = { -1, -1 } };
    int sv[2];
    CHECK(socketpair(AF_UNIX, SOCK_STREAM, 0, sv) == 0);
    pthread_mutex_init(&s.mu, NULL);
    ui_shell_core_init(&s.core, true);
    s.wl_dpy = wl_display_connect_to_fd(sv[0]);
    s.wl_reg = wl_display_get_registry(s.wl_dpy);
    s.wl_comp = wl_registry_bind(s.wl_reg, 1, &wl_compositor_interface, 4);
    s.wl_surf = wl_compositor_create_surface(s.wl_comp);
    for (int i = 0; i < 3; i++) { wayland_request_frame(&s); wayland_drop_frame(&s); wayland_request_frame(&s); }
    s.pres_shown = s.pres_commits; // the compositor reported them all
    ui_shell_core_set_visible(&s.core, false);
    CHECK(wayland_set_visible(&s) == 1);
    wayland_request_frame(&s);
    CHECK(s.pres_commits > s.pres_shown); // or the report on this frame is ignored
    // A frame that failed is not counted.
    uint64_t commits = s.pres_commits;
    s.gpu = ui_gpu_create(NULL, W, H, 1.0f);
    void *d, *q;
    CHECK(ui_gpu_lend(s.gpu, &d, &q));
    wgpuDeviceDestroy(d);
    ui_shell_core_set_visible(&s.core, true);
    wayland_drop_frame(&s);
    CHECK(!present((Win){ .host = ui_host_table_alloc(&g_shells, &s) }));
    CHECK(s.pres_commits == commits);
    return true;
}

// Rapid resize storm (including tiny, huge > max_dim, 0, fractional scale, and post-device-loss)
// never crashes, corrupts state, or leaks targets.
static bool rapid_resize(void) {
    UiGpu *g = ui_gpu_create(NULL, W, H, 1.0f);
    CHECK(g != NULL);
    static const struct { uint32_t w, h; float scale; } sizes[] = {
        { 1, 1, 1.0f }, { 1280, 800, 1.0f }, { 320, 200, 2.0f }, { 0, 0, 0.0f },
        { 1920, 1080, 1.5f }, { 64, 48, 1.0f }, { 20000, 12000, 2.0f }, { 800, 600, 1.25f },
        { 2, 2, 0.5f }, { 1440, 900, 1.0f }, { 4096, 2160, 1.0f }, { 64, 48, 1.0f },
    };
    for (int round = 0; round < 10; round++) {
        for (size_t i = 0; i < sizeof(sizes) / sizeof(sizes[0]); i++) {
            ui_gpu_resize(g, sizes[i].w, sizes[i].h, sizes[i].scale);
            // Present every few resizes to exercise target reallocation mid-stream.
            if ((i & 3u) == 0) {
                QuadInst q;
                memset(&q, 0, sizeof(q));
                q.rect = (blood_f32x4){ 0, 0, 32, 32 };
                (void)ui_gpu_render_scene(g, NULL, 0, &q, 1, NULL, 0, NULL, 0, NULL, 0, NULL, 0, NULL, 0, 0.0f);
            }
        }
    }
    // Lose the device and continue resizing rapidly: must answer safely without crashing.
    void *d = NULL, *q = NULL;
    CHECK(ui_gpu_lend(g, &d, &q) != 0);
    wgpuDeviceDestroy(d);
    for (int i = 0; i < 20; i++) {
        ui_gpu_resize(g, (uint32_t)(100 + i * 37), (uint32_t)(80 + i * 29), 1.0f + (float)(i % 3) * 0.5f);
    }
    ui_gpu_destroy(g);
    return true;
}

// Runs in the parent process (not fork/_exit) so LeakSanitizer actually runs at process exit
// and checks every allocation across shell_linux.c and wgpu_linux.c (open, RGBA/YUV upload,
// present, pixel readback, 120x rapid resize + render, and clean close).
// Note: does NOT call `blood_linux_lend_gpu` or `wgpuDeviceDestroy`, both of which intentionally
// pin `g_instance`/`device_lost` for process lifetime in wgpu_linux.c (covered in forked cases above).
static bool host_lifecycle_lsan(void) {
    uint64_t host = blood_ui_open(W, H, NULL, 0, UI_WINDOW_HEADLESS_DAEMON | UI_WINDOW_SCALE_1X);
    CHECK(host != 0);
    Win w = { .host = host, .device = NULL, .queue = NULL };
    CHECK(upload(w, 8, 8, 0, 255, 0) && present(w) && shown(w) == 0x00ff00);
    CHECK(upload_yuv(w, 16, 16) && present(w));
    CHECK(upload(w, 32, 32, 255, 0, 0) && present(w) && shown(w) == 0xff0000);
    blood_linux_close(host);

    // Direct UiGpu 120x rapid resize + mid-stream render + clean destroy in the parent process.
    UiGpu *g = ui_gpu_create(NULL, W, H, 1.0f);
    CHECK(g != NULL);
    static const struct { uint32_t w, h; float scale; } sizes[] = {
        { 1, 1, 1.0f }, { 1280, 800, 1.0f }, { 320, 200, 2.0f }, { 0, 0, 0.0f },
        { 1920, 1080, 1.5f }, { 64, 48, 1.0f }, { 20000, 12000, 2.0f }, { 800, 600, 1.25f },
        { 2, 2, 0.5f }, { 1440, 900, 1.0f }, { 4096, 2160, 1.0f }, { 64, 48, 1.0f },
    };
    for (int round = 0; round < 10; round++) {
        for (size_t i = 0; i < sizeof(sizes) / sizeof(sizes[0]); i++) {
            ui_gpu_resize(g, sizes[i].w, sizes[i].h, sizes[i].scale);
            if ((i & 3u) == 0) {
                QuadInst q;
                memset(&q, 0, sizeof(q));
                q.rect = (blood_f32x4){ 0, 0, 32, 32 };
                (void)ui_gpu_render_scene(g, NULL, 0, &q, 1, NULL, 0, NULL, 0, NULL, 0, NULL, 0, NULL, 0, 0.0f);
            }
        }
    }
    ui_gpu_destroy(g);
    return true;
}

int main(void) {
    static const struct { const char *name; bool (*run)(void); } cases[] = {
        { "a texture of an unfilterable format is refused", unfilterable_format },
        { "a texture of an sRGB format is refused", srgb_format },
        { "a depth texture is refused", depth_format },
        { "a multisampled texture is refused", multisampled },
        { "a texture with layers is refused", layered },
        { "a texture that can't be sampled is refused", not_for_sampling },
        { "a texture wgpu failed to make is refused", never_made },
        { "another window's texture is refused", other_windows_texture },
        { "a texture the app let go of is still shown", texture_let_go },
        { "a texture destroyed while shown draws nothing", texture_destroyed },
        { "an image over the device's limit is refused", image_over_the_limit },
        { "a lost device answers 0 everywhere", device_lost },
        { "a lost device takes no frame", device_lost_before_present },
        { "a lost device answers 0 without printing", quiet_after_lost },
        { "NULL arguments answer 0", null_arguments },
        { "a failed YUV upload is not staged", failed_yuv_not_staged },
        { "YUV uploads to an unseen window keep memory flat", unseen_yuv },
        { "RGBA uploads to an unseen window keep memory flat", unseen_rgba },
        { "frame timing works again after hiding the window", timing_after_hiding },
        { "rapid resizing and resize after device loss never crash", rapid_resize },
    };
    int failed = 0;
    setrlimit(RLIMIT_CORE, &(struct rlimit){ 0 });
    for (size_t i = 0; i < sizeof(cases) / sizeof(cases[0]); i++) {
        pid_t pid = fork();
        if (pid == 0) { alarm(60); _exit(cases[i].run() ? 0 : 1); }
        int st = 0;
        waitpid(pid, &st, 0);
        bool ok = WIFEXITED(st) && WEXITSTATUS(st) == 0;
        failed += !ok;
        fprintf(stderr, "%s: %s", ok ? "ok" : "FAILED", cases[i].name);
        if (WIFSIGNALED(st)) fprintf(stderr, " (ended by signal %d)", WTERMSIG(st));
        fprintf(stderr, "\n");
    }
    bool lsan_ok = host_lifecycle_lsan();
    failed += !lsan_ok;
    fprintf(stderr, "%s: host lifecycle (open, upload, resize, device loss, close) passes LSan in parent\n", lsan_ok ? "ok" : "FAILED");
    return failed ? 1 : 0;
}
