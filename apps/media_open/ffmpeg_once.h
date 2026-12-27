// Process-wide one-time FFmpeg log silencer shared across all Zonda C translation units.
// Prevents cross-TU data races on FFmpeg's non-atomic global `av_log_level` when multiple
// C modules (`encode.c`, `frames.c`, `media_import.c`, `mix.c`, `player/source.c`) are linked
// into the same binary (`zondad`, `zonda_ui`).
#pragma once

#include "../platform_compat.h"
#include <libavutil/log.h>

#if defined(_WIN32)
#define ZONDA_SHARED_ONCE_ATTR __declspec(selectany)
#else
#define ZONDA_SHARED_ONCE_ATTR __attribute__((weak))
#endif

ZONDA_SHARED_ONCE_ATTR zonda_once_t g_zonda_ffmpeg_quiet_once = ZONDA_ONCE_INIT;

static inline void zonda_ffmpeg_quiet_cb(void) {
    av_log_set_level(AV_LOG_QUIET);
}

static inline void zonda_ffmpeg_quiet_once(void) {
    zonda_once(&g_zonda_ffmpeg_quiet_once, zonda_ffmpeg_quiet_cb);
}
