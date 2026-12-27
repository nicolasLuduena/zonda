# ADR-0006: Release Licensing — MIT Zonda with LGPL-Only Dynamic FFmpeg

- **Status:** Accepted
- **Date:** 2026-12-27
- **Supersedes:** Deferred public-binary licensing gate in [ADR-0004](0004-ffmpeg-packaging-and-licensing.md)

## Context

[ADR-0004](0004-ffmpeg-packaging-and-licensing.md) isolated FFmpeg behind Zonda's media boundary and gated public binary distribution on an explicit choice between:

- **Option A (GPL distribution):** Ship Zonda under GPL-compatible terms with corresponding source offers for bundled GPL FFmpeg + `libx264`/`libx265`.
- **Option B (LGPL + OpenH264 / Hardware Encoders):** Keep Zonda permissively licensed and dynamically link an LGPL-only FFmpeg build compiled without `--enable-gpl`, `--enable-nonfree`, `libx264`, or `libx265`, using OS hardware H.264 encoders (`h264_videotoolbox`, `h264_mf`, VA-API) with Cisco OpenH264 (BSD-2-Clause) as software fallback.
- **Option C (Hybrid LGPL decode + external `ffmpeg` encode):** Keep LGPL FFmpeg in-process for decode and shell out to a user-supplied `ffmpeg` binary for H.264 export.

Zonda now builds and packages prebuilt desktop releases across Linux x64, macOS arm64, and Windows x64 (`.github/workflows/release-bundle.yml`), where publication is explicitly blocked until `FFMPEG_LICENCE_ADR` points to an accepted ADR.

## Decision

Zonda adopts **Option B**:

### 1. Zonda License

Zonda's own source code and prebuilt executables (`zonda-ui`, `zondad`, `zonda`) are licensed under the **MIT License** (root [`LICENSE`](../../LICENSE)).

### 2. LGPL-Only Dynamically Linked FFmpeg Across All Release Platforms

Every official prebuilt Zonda release dynamically links **LGPL-only FFmpeg** compiled **without** `--enable-gpl`, **without** `--enable-nonfree`, and **without** GPL codecs (`libx264`, `libx265`):

| Platform | FFmpeg Artifact & Version | Effective FFmpeg License | Dynamic Libraries Bundled |
| --- | --- | --- | --- |
| **Linux x64** | Official signed source tarball `ffmpeg-9.0.2.tar.xz` (`https://ffmpeg.org/releases/ffmpeg-9.0.2.tar.xz`, SHA-256 `8c3850283eb25fa026482078a04051e0be17347b09ef81a0849bec15a96e002e`) | **LGPLv3** (`COPYING.LGPLv3`; `--enable-version3` is required for Apache-2.0 `libopencore-amrnb`) | `lib/libav*.so.*`, `lib/libsw*.so.*`, `lib/libopenh264.so.*` and transitive FFmpeg-only codec shared libraries via `DT_RPATH=$ORIGIN/../lib` |
| **macOS arm64** | Official signed source tarball `ffmpeg-9.0.2.tar.xz` (`https://ffmpeg.org/releases/ffmpeg-9.0.2.tar.xz`, SHA-256 `8c3850283eb25fa026482078a04051e0be17347b09ef81a0849bec15a96e002e`) built by `tools/build-macos-ffmpeg.sh` | **LGPLv2.1+** (`COPYING.LGPLv2.1`) | `Zonda.app/Contents/Frameworks/libav*.dylib`, `libsw*.dylib`, `libopenh264*.dylib`, and transitive permissive/LGPL codec dylibs via `@rpath` / `@loader_path` |
| **Windows x64** | Pinned `FFmpeg-Builds` `autobuild-2026-11-30-12-45`: `ffmpeg-n9.1-7-gb19b76de55-win64-lgpl-shared-9.1.zip` (`https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/download/autobuild-2026-11-30-12-45/ffmpeg-n9.1-7-gb19b76de55-win64-lgpl-shared-9.1.zip`, SHA-256 `6a8af335105d39a89a4314b03d913e5e2d37a54301ba3c88e9d4a02b04fdced7`) | **LGPLv3** (upstream `LICENSE.txt`) | `bin/avcodec-63.dll`, `avformat-63.dll`, `avutil-61.dll`, `swscale-10.dll`, `swresample-7.dll` |

#### Exact Build Configuration Flags

- **Linux x64** (`.github/actions/setup/action.yml`):
  ```text
  ./configure --prefix=/usr --libdir=/usr/lib/x86_64-linux-gnu --enable-shared --disable-static \
    --disable-doc --disable-debug --disable-ffplay --disable-autodetect --enable-version3 \
    --enable-zlib --enable-libxml2 --enable-librsvg --enable-libopenh264 --enable-libvpx \
    --enable-libaom --enable-libtheora --enable-libvorbis --enable-libopus --enable-libmp3lame \
    --enable-libgsm --enable-libopencore-amrnb --enable-libwebp --enable-libjxl
  ```
- **macOS arm64** (`tools/build-macos-ffmpeg.sh`, using permissive/LGPL Homebrew codec dependencies `nasm pkg-config openh264 libvpx aom libvorbis opus lame webp`):
  ```text
  ./configure --prefix="$PREFIX" --enable-shared --disable-static \
    --disable-doc --disable-debug --disable-ffplay --disable-autodetect \
    --enable-zlib --enable-videotoolbox --enable-audiotoolbox \
    --enable-libopenh264 --enable-libvpx --enable-libaom --enable-libvorbis \
    --enable-libopus --enable-libmp3lame --enable-libwebp
  ```
- **Windows x64** (`tools/fetch-win-sdks.py`): prebuilt LGPL shared SDK from `FFmpeg-Builds` (`win64-lgpl-shared-9.1`, pinned by SHA-256).

### 3. H.264 Encoding Strategy

In `apps/encode/encode.c`, MP4 H.264 encoding tries available encoders in resilient order and cleanly frees/retries on `avcodec_open2` failure (for example on headless VMs or hosts without hardware encode drivers):

1. **OS hardware H.264 encoder when available:**
   - macOS: `h264_videotoolbox`
   - Windows: `h264_mf`
2. **`libx264` (local developer / source builds only):** used only if the host's local FFmpeg runtime provides it; never bundled in official releases.
3. **`libopenh264` (BSD-2-Clause software fallback):** built into every official LGPL FFmpeg release on Linux, macOS, and Windows.
4. **Generic fallback:** `avcodec_find_encoder(AV_CODEC_ID_H264)`.

Consistent with ADR-0004, local developer and source builds may still link system FFmpeg packages (including `libx264` if installed locally), while CI and official release artifacts strictly build and package LGPL-only FFmpeg.

### 4. Compliance Obligations Enforced by CI & Packaging

Every official release workflow and packaging script enforces the following invariants:

1. **Dynamic linking only:** FFmpeg is always built with `--enable-shared --disable-static` and shipped as replaceable shared libraries (`*.so.*` on Linux, `*.dylib` in `Zonda.app/Contents/Frameworks/` on macOS, `*.dll` beside executables on Windows) in compliance with LGPL §4(d) / §6(b).
2. **Automated non-GPL / non-nonfree verification:**
   - Linux setup and `packaging/linux/stage-bundle.sh` fail if `ffmpeg -buildconf` contains `--enable-gpl` or `--enable-nonfree`, or if `libx264`/`libx265` appear in the staged library set.
   - `tools/build-macos-ffmpeg.sh` and `packaging/macos/stage-bundle.sh` fail if `ffmpeg -buildconf` contains `--enable-gpl` or `--enable-nonfree`, or if `libx264`/`libx265` appear in `Contents/Frameworks/`.
   - `tools/fetch-win-sdks.py` and `packaging/windows/stage-bundle.py` pin the exact `win64-lgpl-shared` SHA-256 and verify that `LICENSE.txt` is an LGPL license text.
3. **Complete license & notice bundling:** Every platform archive ships:
   - Zonda's root `LICENSE` (MIT)
   - `LICENSE-FFMPEG.txt` (exact `COPYING.LGPLv3` on Linux/Windows, `COPYING.LGPLv2.1` on macOS)
   - `THIRD-PARTY-NOTICES.md` (recording FFmpeg source URLs, SHA-256 digests, and third-party notices)
   - Bundled font licenses (`LICENSE-*.txt`)
4. **Release gate unlock:** `.github/workflows/release-bundle.yml` sets `FFMPEG_LICENCE_ADR: "0006-ffmpeg-release-licensing.md"`.

## Alternatives Considered

- **Option A (GPLv2+/GPLv3 distribution):** Rejected because Zonda intends to remain MIT-licensed without imposing GPL copyleft on downstream integrators or requiring Zonda to host full corresponding source bundles for GPL codec dependencies.
- **Option C (Hybrid LGPL decode + external `ffmpeg` CLI encode):** Rejected because requiring users to install an external `ffmpeg` binary breaks zero-setup out-of-the-box MP4 export on desktop platforms, while `h264_videotoolbox` / `h264_mf` + `libopenh264` deliver self-contained H.264 export under LGPL + BSD terms.

## Consequences

- **Positive:** Unblocks public cross-platform releases (Linux x64, macOS arm64, Windows x64) under MIT with clean LGPL compliance, deterministic SHA-256-pinned FFmpeg builds across all three OSes, hardware-accelerated H.264 on macOS/Windows, and reliable software fallback everywhere.
- **Trade-off:** Software H.264 encoding on Linux (and headless fallback paths) uses `libopenh264` rather than `libx264`, and CI tests cannot rely on GPL `libx265` to synthesize `.hevc` fixtures (tests embed a minimal Annex-B HEVC frame instead).
- **Verification:** CI verifies non-GPL FFmpeg configuration on every build, tests MP4 encode/decode round-trips against LGPL FFmpeg, and stages + smoke-checks bundles containing `LICENSE`, `LICENSE-FFMPEG.txt`, and `THIRD-PARTY-NOTICES.md` on all three platforms.
