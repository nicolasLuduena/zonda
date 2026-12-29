// macOS-specific C interface on top of the shared WindowHost ABI (../ui_host_abi.h):
// MacUnsafeHost native texture binding, optional Metal post-pass hook, a11y_mac.m, and metal_mac.m.
#pragma once
#include "../ui_host_abi.h"

#ifdef __cplusplus
extern "C" {
#endif

// Capability mask returned by macOS blood_ui_capabilities() (all 15 UI_CAP_* bits).
#define UI_CAP_MAC_ALL           0x7FFFuLL

// blood_mac_set_external_texture's flags: the texels are premultiplied already; an IOSurface or
// CVPixelBuffer holds linear values rather than sRGB-encoded ones.
#define UI_EXT_PREMULTIPLIED 1u
#define UI_EXT_LINEAR        2u

// TextRun.align backdrop polarity bits (bits 4..5; 0 = auto).
#ifndef UI_RUN_ON_LIGHT
#define UI_RUN_ON_LIGHT      0x10u
#endif
#ifndef UI_RUN_ON_DARK
#define UI_RUN_ON_DARK       0x20u
#endif

// macOS-only unsafe native-pointer binding (extern service MacUnsafeHost in pkg/ui/host/abi.blood):
// binds id<MTLTexture>, CVPixelBufferRef, or IOSurfaceRef (retained until replaced or cleared) to
// external slot 1..UI_MAX_EXTERNAL with UI_EXT_* flags. Returns 1 when bound.
uint64_t blood_mac_set_external_texture(uint64_t host, uint64_t slot, uint64_t kind, uint64_t object, uint64_t flags);

// C-only native window handle & optional Metal post-pass hook.
typedef void (*UiMetalPostPassFn)(void *ctx, void *mtl_device, void *mtl_cmd_buf, void *mtl_target_tex, uint32_t w_pt, uint32_t h_pt, float scale);
void *blood_mac_nswindow(uint64_t host);
void  blood_mac_set_post_pass(uint64_t host, UiMetalPostPassFn fn, void *ctx);

// Thin join between shell_mac.m and dialog_mac.m (link-safe when dialog_mac.m is omitted).
typedef void (*UiMacDialogCloseHook)(uint64_t host);
void ui_mac_dialog_set_close_hook(UiMacDialogCloseHook on_close);
bool ui_mac_shell_alive(uint64_t host);

// Cross-platform Zonda UI host extensions (unified across Linux, macOS, and Windows).
uint64_t blood_ui_next_shown_ns(uint64_t host, uint64_t *refresh_ns);
uint64_t blood_ui_upload_external_premul(
    uint64_t host, uint64_t slot, const uint8_t *pixels, uint64_t pixels_len,
    uint64_t w, uint64_t h, uint64_t row_bytes
);
uint64_t blood_ui_upload_external_yuv420(
    uint64_t host, uint64_t slot, const uint8_t *const planes[3], const uint32_t strides[3], uint32_t w, uint32_t h
);
uint64_t blood_ui_font_bytes(
    uint64_t host, uint64_t face, const uint8_t *bytes, uint64_t bytes_len, uint64_t weight
);
int32_t blood_ui_dialog_open(
    uint64_t host,
    const uint8_t *title, uint64_t title_len,
    const uint8_t *prompt, uint64_t prompt_len,
    const uint8_t *dir, uint64_t dir_len,
    const uint8_t *exts_nl, uint64_t exts_nl_len,
    uint32_t flags
);
int32_t blood_ui_dialog_save(
    uint64_t host,
    const uint8_t *title, uint64_t title_len,
    const uint8_t *prompt, uint64_t prompt_len,
    const uint8_t *dir, uint64_t dir_len,
    const uint8_t *default_name, uint64_t default_name_len,
    const uint8_t *exts_nl, uint64_t exts_nl_len
);
int32_t  blood_ui_dialog_poll(uint64_t host, uint64_t *out_token, uint64_t *out_len);
int32_t  blood_ui_dialog_cancel(uint64_t host);
uint64_t blood_ui_dialog_result_copy(uint64_t token, uint8_t *out, uint64_t out_cap);
void     blood_ui_dialog_result_free(uint64_t token);
int32_t  blood_ui_open_url(uint64_t host, const uint8_t *url, uint64_t url_len);
int32_t  blood_ui_reveal_file(uint64_t host, const uint8_t *path, uint64_t path_len);
int32_t  blood_ui_notify(
    const uint8_t *title, uint64_t title_len,
    const uint8_t *body, uint64_t body_len,
    uint32_t has_subtitle, const uint8_t *subtitle, uint64_t subtitle_len,
    uint32_t has_identifier, const uint8_t *identifier, uint64_t identifier_len
);
uint64_t blood_ui_clipboard_types(uint64_t host, uint8_t *out, uint64_t cap);
uint64_t blood_ui_clipboard_read_mime(
    uint64_t host, const uint8_t *mime, uint64_t mime_len, uint8_t *out, uint64_t cap
);

// Default NSNotificationCenter names posted by UiWinDelegate when AppKit reports a failed
// full-screen transition via windowDidFailToEnterFullScreen: or windowDidFailToExitFullScreen:
// (AppKit defines no public NSWindow notification constants for those two delegate callbacks).
// Posted synchronously with `object = window` (and nil userInfo) after resetting in-flight
// shell flags and releasing the shell borrow.
#define UI_MAC_WINDOW_DID_FAIL_TO_ENTER_FULLSCREEN_NOTIFICATION \
    "BloodUiWindowDidFailToEnterFullScreenNotification"
#define UI_MAC_WINDOW_DID_FAIL_TO_EXIT_FULLSCREEN_NOTIFICATION \
    "BloodUiWindowDidFailToExitFullScreenNotification"

// Custom per-material Metal fragment pipeline slots (1..UI_MAX_MATERIALS), selected when
// QuadInst.kind == UI_QUAD_MATERIAL_BASE + slot (reusing quad_vs and quad_fs's dual-source
// QuadFOut blend contract; pass msl_src == NULL / msl_len == 0 to clear). Returns slot or 0.
#define UI_QUAD_MATERIAL_BASE 64u
#define UI_MAX_MATERIALS      8u
uint32_t blood_mac_register_material(uint64_t host, uint32_t slot, const char *msl_src, uint64_t msl_len, const char *fn_name, uint64_t fn_len);

// Native macOS accessibility adapter internal C interface (a11y_mac.m -> shell_mac.m).
typedef struct UiMacA11y UiMacA11y;
typedef void (*UiA11yActionCb)(void *ctx, uint32_t action, uint64_t node_id);
UiMacA11y *ui_mac_a11y_create(void *ns_view_or_null, UiA11yActionCb cb, void *ctx);
void       ui_mac_a11y_set_ui_scale(UiMacA11y *a, float ui_scale);
bool       ui_mac_a11y_update(
    UiMacA11y *a,
    const UiA11yNode *nodes, uint64_t node_count,
    const uint64_t *removed, uint64_t removed_count,
    const uint8_t *text_bytes, uint64_t text_len,
    uint64_t focus_id, bool focus_changed
);
bool       ui_mac_a11y_announce(UiMacA11y *a, const uint8_t *text, uint64_t text_len, bool polite);
void       ui_mac_a11y_reset_cursor_rects(UiMacA11y *a);
void       ui_mac_a11y_set_cursor_override(UiMacA11y *a, bool active);
void       ui_mac_a11y_sync_cursor_rects(UiMacA11y *a);
void      *ui_mac_a11y_root_children(UiMacA11y *a);
void      *ui_mac_a11y_focused_element(UiMacA11y *a);
void      *ui_mac_a11y_hit_test(UiMacA11y *a, float screen_x, float screen_y);
uint64_t   ui_mac_a11y_node_count(UiMacA11y *a);
void       ui_mac_a11y_detach(UiMacA11y *a);
void       ui_mac_a11y_destroy(UiMacA11y *a);

// Metal renderer internal C interface (metal_mac.m -> shell_mac.m).
typedef struct UiMetal UiMetal;
UiMetal *ui_metal_create(void *ca_metal_layer_or_null, uint32_t width_pt, uint32_t height_pt, float scale, bool headless);
void     ui_metal_resize(UiMetal *m, uint32_t width_pt, uint32_t height_pt, float scale);
uint64_t ui_metal_render(
    UiMetal *m,
    const QuadInst *quads, uint32_t quad_count,
    const TextRun *runs, uint32_t run_count,
    const uint8_t *text_bytes, uint64_t text_len,
    const StrokeInst *strokes, uint32_t stroke_count,
    const ImageInst *images, uint32_t image_count,
    bool sync_transaction,
    float sidebar_w_pt
);
uint64_t ui_metal_gpu_fence(UiMetal *m, uint64_t token);
// UI_METAL_FRAME_NO_GLYPH_BUDGET suppresses per-frame cold-glyph deferral without forcing a
// synchronous CATransaction present.
#define UI_METAL_FRAME_SYNC            (1u << 0)
#define UI_METAL_FRAME_OFFSCREEN       (1u << 1)
#define UI_METAL_FRAME_NO_GLYPH_BUDGET (1u << 2)
// The full frame: clip slots 0..clip_count are the frame's clips, the ones StrokeInst.meta[0] and
// TriInst.meta[0] name; shaped text and icon clips take the slots after them.
uint64_t ui_metal_render_frame(
    UiMetal *m, const QuadInst *quads, uint32_t quad_count, const TriInst *tris, uint32_t tri_count,
    const IconRun *icons, uint32_t icon_count, const TextRun *runs, uint32_t run_count,
    const uint8_t *text_bytes, uint64_t text_len, const StrokeInst *strokes, uint32_t stroke_count,
    const ImageInst *images, uint32_t image_count, const ClipRect *clips, uint32_t clip_count,
    float sidebar_w_pt, uint32_t flags
);
bool     ui_metal_register_face(UiMetal *m, uint32_t face, const uint8_t *spec, uint64_t spec_len, uint32_t weight);
bool     ui_metal_register_face_bytes(UiMetal *m, uint32_t face, const uint8_t *bytes, uint64_t len, uint32_t weight);
bool     ui_metal_set_face_features(UiMetal *m, uint32_t face, const uint8_t *spec, uint64_t spec_len);
uint64_t ui_metal_field_offsets(UiMetal *m, const uint8_t *text, uint64_t len, float size, uint64_t face, const uint64_t *bytes, uint64_t count, float *out, uint64_t cap);
bool     ui_metal_measure_text_cached(UiMetal *m, const uint8_t *text, uint64_t text_len, float size_pt, uint32_t weight, float *width);
float    ui_metal_measure_text(UiMetal *m, const uint8_t *text, uint64_t text_len, float size_pt, uint32_t weight, const uint8_t *family, uint64_t family_len);
bool     ui_metal_font_metrics(UiMetal *m, float size_pt, uint32_t face, float out[4]);
uint32_t ui_metal_upload_image(UiMetal *m, uint32_t image, const uint8_t *rgba, uint64_t len, uint32_t w, uint32_t h);
void     ui_metal_release_image(UiMetal *m, uint32_t image);
bool     ui_metal_set_external(UiMetal *m, uint32_t slot, uint32_t kind, void *object, uint32_t flags);
bool     ui_metal_upload_external(UiMetal *m, uint32_t slot, const uint8_t *px, uint64_t len, uint32_t w, uint32_t h, uint64_t row_bytes, uint32_t order);
bool     ui_metal_upload_external_premul(UiMetal *m, uint32_t slot, const uint8_t *px, uint64_t len, uint32_t w, uint32_t h, uint64_t row_bytes);
bool     ui_metal_upload_external_yuv420(UiMetal *m, uint32_t slot, const uint8_t *const planes[3], const uint32_t strides[3], uint32_t w, uint32_t h);
bool     ui_metal_clear_external(UiMetal *m, uint32_t slot);
uint64_t ui_metal_evict_icon(UiMetal *m, const uint8_t *key, uint64_t key_len);
void     ui_metal_set_icon_ready_cb(UiMetal *m, void (*cb)(void *), void *ctx);
void     ui_metal_set_shader_ready_cb(UiMetal *m, void (*cb)(void *), void *ctx);
void     ui_metal_set_post_pass(UiMetal *m, UiMetalPostPassFn fn, void *ctx);
void     ui_metal_set_overlay_layer(UiMetal *m, void *ca_metal_layer_or_null);
bool     ui_metal_register_material(UiMetal *m, uint32_t slot, const char *msl_src, size_t msl_len, const char *fn_name, size_t fn_len, char *err_buf, size_t err_cap);
bool     ui_metal_reload_shaders_from_source(UiMetal *m, const char *msl_src, size_t len, char *err_buf, size_t err_cap);
bool     ui_metal_reload_shaders_async(UiMetal *m, const uint8_t *msl_src, uint64_t len);
uint64_t ui_metal_shader_reload_status(UiMetal *m, uint8_t *msg_out, uint64_t msg_cap);
uint64_t ui_metal_dropped_frames(UiMetal *m);
uint64_t ui_metal_dropped_quads(UiMetal *m);
bool     ui_metal_trace_enabled(const UiMetal *m);
void     ui_metal_trace_sync_tx(UiMetal *m, uint32_t reason_mask, bool flushed, uint64_t flush_ns);
bool     ui_metal_save_png(UiMetal *m, const char *path);
bool     ui_metal_screenshot(UiMetal *m, const char *path);
uint64_t ui_metal_read_pixels(UiMetal *m, uint8_t *dst, uint64_t dst_cap);
void     ui_metal_destroy(UiMetal *m);

#ifdef __cplusplus
}
#endif
