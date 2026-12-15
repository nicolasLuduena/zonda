# ADR-0004: FFmpeg Packaging, CI Pinning, and H.264 Licensing Trade-Offs

- **Status:** Accepted
- **Date:** 2026-12-15

## Context

The P0-1 120Hz viewport spike (`docs/spikes/p0-1-viewport-120hz.md`) verified that in-process `ffmpeg-next = "9.1.0"` with a recycled planar `YUV420P` triple-buffer achieves **~1,272 fps** 1080p H.264 decode and low-latency seeking, compared to ~323 fps and 30–80 ms respawn stalls for an `ffmpeg` CLI pipe.

However, linking `ffmpeg-next 9.1` introduces two operational and legal constraints that must be explicit before video and MP4 export slices land:

1. **System version skew:** `ffmpeg-next 9.1` requires FFmpeg 9.x C headers (`libavcodec 63`, `libavformat 63`, `libswscale 10`), `pkg-config`, and `libclang` for `bindgen`. Rolling distros like Arch Linux ship FFmpeg 9.1 natively, whereas Ubuntu LTS CI runners ship FFmpeg 6.x/7.x.
2. **H.264 / `libx264` GPL licensing:** Software H.264 encoding in FFmpeg commonly relies on `libx264`, which is **GPLv2+** (upgrading any linked FFmpeg binary to GPL). Shipping prebuilt desktop binaries linked against a GPL FFmpeg build has distribution obligations that differ sharply from local developer builds.

## Decision

### 1. Isolate `ffmpeg-next 9.1` Strictly in `zonda-media`

- Development builds use `ffmpeg-next = "9.1.0"` against system or pinned FFmpeg 9.x headers, isolated strictly inside `zonda-media` behind internal decode/encode traits.
- Track A (Project + static image/PDF/text editing and PNG/JPG/WebP export) does **not** depend on `zonda-media`, so contributors working on Core, static rendering, or UI shell slices never need FFmpeg headers or `libclang` to compile and test.

### 2. Pinned & Cached FFmpeg 9.x + `libclang` in CI

- GitHub Actions CI (`CI0`) MUST NOT rely on Ubuntu LTS's default `apt` FFmpeg packages (6.x/7.x).
- CI provisions and caches a **pinned FFmpeg 9.x SDK** (prebuilt cached artifact or pinned source build with `PKG_CONFIG_PATH` configured) alongside `libclang`, ensuring deterministic builds of `zonda-media` across PRs.

### 3. Explicit Pre-Release Licensing Gate for Public Binaries

- **Local / dev / source builds:** Linking system FFmpeg (including `libx264` when present) is permitted for development, local testing, and source builds.
- **Public binary distribution (deferred decision gate before v0.1 public release):** Before publishing prebuilt Zonda desktop binaries, the project MUST explicitly choose and document one distribution strategy in a follow-up ADR:
  - **Option A (GPL distribution):** Ship Zonda binaries under GPL-compatible terms with full corresponding source offers for bundled FFmpeg + `libx264`.
  - **Option B (LGPL + OpenH264 / Hardware Encoders):** Build an LGPL-only dynamically linked FFmpeg without `--enable-gpl`/`libx264`, using OS hardware H.264 encoders (VA-API / VideoToolbox / MediaFoundation) with Cisco OpenH264 (or royalty-free AV1/VP9) as software fallback.
  - **Option C (Hybrid LGPL decode + external `ffmpeg` encode):** Keep LGPL FFmpeg in-process for 120Hz decode/scrubbing while invoking a user-supplied external `ffmpeg` binary for GPL-encumbered H.264 MP4 export.

## Alternatives Considered

- **Use `ffmpeg` CLI pipes for everything:** Rejected for playback; spike measurements proved ~4× slower decode and unacceptable 30–80 ms seek stalls during 120Hz timeline scrubbing.
- **Downgrade to `ffmpeg-next 6/7` for Ubuntu LTS convenience:** Rejected; breaks local Arch Linux development hosts running FFmpeg 9.1 and forces an older API surface.
- **Ignore H.264 licensing until after shipping binaries:** Rejected; creates avoidable legal compliance risk at release time.

## Consequences

- **Positive:** Preserves verified ~1,272 fps 120Hz playback performance, keeps static-image development free of FFmpeg/libclang friction, guarantees reproducible CI builds on Ubuntu runners, and surfaces the GPL vs. LGPL binary distribution decision before any public release.
- **Trade-off:** CI setup (`CI0`) must maintain a cached FFmpeg 9.x SDK artifact rather than a one-line `apt install libavcodec-dev`, and a follow-up licensing ADR is required prior to publishing public binaries.
- **Verification invariants (`docs/agents/verification.md`):** `zonda-media` remains strictly isolated at L3 (never imported by `zonda-doc`, `zonda-engine`, or `zonda-render`), and MP4 export verification uses decoded-frame codec tolerances.
