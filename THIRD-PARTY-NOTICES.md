# Third-Party Notices

Works of others that are part of Zonda's own programs. What comes with the Blood packages is listed in
[pkg/vendor/THIRD-PARTY-NOTICES.md](pkg/vendor/THIRD-PARTY-NOTICES.md) and
[vendor/blood/THIRD-PARTY-NOTICES.md](vendor/blood/THIRD-PARTY-NOTICES.md).

## Noto Color Emoji — SIL Open Font License 1.1

`apps/text/fonts/Noto-COLRv1.ttf` draws the emojis of a project's texts. It is version 2.051, unchanged.

- Copyright 2022 Google Inc. Noto is a trademark of Google Inc.
- Licensed under the SIL Open Font License, Version 1.1: [LICENSE-Noto-COLRv1.txt](apps/text/fonts/LICENSE-Noto-COLRv1.txt)
- Source: <https://github.com/googlefonts/noto-emoji/blob/v2.051/fonts/Noto-COLRv1.ttf>
- SHA-256: `0ae57fe58645638523ba35f388d93739d292539a9acb84df5700c81b1e1a28d2`

## Liberation Fonts — SIL Open Font License 1.1

`apps/text/fonts/Liberation*.ttf` draw the letters of a project's texts.

- Digitized data copyright (c) 2010 Google Corporation, with Reserved Font Arimo, Tinos and Cousine
- Copyright (c) 2012 Red Hat, Inc., with Reserved Font Name Liberation
- Licensed under the SIL Open Font License, Version 1.1: [LICENSE-OFL-1.1.txt](apps/text/fonts/LICENSE-OFL-1.1.txt)

## HarfBuzz — Old MIT License

`apps/text/lib/libzonda_harfbuzz.a` shapes text on the canvas. It is built from HarfBuzz 13.0.0 with
Zonda's work-limit and crash-fix patch (`tools/fetch-harfbuzz.patch`, applied by `tools/fetch-harfbuzz`)
and symbol-prefixed as `zonda_hb_*`.

- Copyright © 2010-2026 Google, Inc., Behdad Esfahbod, and HarfBuzz contributors
- Source: <https://github.com/harfbuzz/harfbuzz/releases/tag/13.0.0>
- Licensed under the Old MIT License (HarfBuzz `COPYING`):

> Permission is hereby granted, without written agreement and without
> license or royalty fees, to use, copy, modify, and distribute this
> software and its documentation for any purpose, provided that the
> above copyright notice and the following two paragraphs appear in
> all copies of this software.
>
> IN NO EVENT SHALL THE COPYRIGHT HOLDER BE LIABLE TO ANY PARTY FOR
> DIRECT, INDIRECT, SPECIAL, INCIDENTAL, OR CONSEQUENTIAL DAMAGES
> ARISING OUT OF THE USE OF THIS SOFTWARE AND ITS DOCUMENTATION, EVEN
> IF THE COPYRIGHT HOLDER HAS BEEN ADVISED OF THE POSSIBILITY OF SUCH
> DAMAGE.
>
> THE COPYRIGHT HOLDER SPECIFICALLY DISCLAIMS ANY WARRANTIES, INCLUDING,
> BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND
> FITNESS FOR A PARTICULAR PURPOSE. THE SOFTWARE PROVIDED HEREUNDER IS
> ON AN "AS IS" BASIS, AND THE COPYRIGHT HOLDER HAS NO OBLIGATION TO
> PROVIDE MAINTENANCE, SUPPORT, UPDATES, ENHANCEMENTS, OR MODIFICATIONS.

## wgpu-native — MIT License or Apache License 2.0

`vendor/blood/pkg/ui/linux/third_party/lib/libwgpu_native.a` provides the WebGPU/Vulkan rendering
backend statically linked into Zonda binaries. It is pinned to `v29.0.1.1` in `tools/fetch-wgpu`.

- Copyright (c) wgpu-native and gfx-rs contributors
- Source: <https://github.com/gfx-rs/wgpu-native/releases/tag/v29.0.1.1>
- Dual-licensed under the MIT License or the Apache License, Version 2.0 (see the MIT and Apache 2.0
  texts in `BLOOD-THIRD-PARTY-NOTICES.md` / `vendor/blood/THIRD-PARTY-NOTICES.md`).

## Blood Runtime, Standard Library, and Vendored Packages — MIT License (+ Notices)

Zonda is compiled with Blood `0.0.23` (`tools/fetch-toolchain`) and vendors Blood's pure packages
under `pkg/vendor/` (`ansi`, `bsqlite`, `color`, `html`, `http`, `image`, `md`, `schedule`, `tls`,
`walk`, `watch`) and `vendor/blood/` (`abi`, `verify`, `ui` with Zonda's Linux host patch).

- Copyright (c) 2026 Anomaly
- Licensed under the MIT License (`pkg/vendor/LICENSE` / `BLOOD-LICENSE.txt`).
- Embedded third-party notices and Unicode character tables:
  - `pkg/vendor/THIRD-PARTY-NOTICES.md` and `vendor/blood/THIRD-PARTY-NOTICES.md` (bundled as `BLOOD-THIRD-PARTY-NOTICES.md`)
  - `pkg/vendor/UNICODE-LICENSE.txt` (bundled as `UNICODE-LICENSE.txt`)

## AppImage Type-2 Runtime — MIT License

Linux `.AppImage` releases prepend the official pinned `AppImage/type2-runtime` (`20251108`,
`runtime-x86_64`), configured in `.github/workflows/release-bundle.yml`.

- Copyright (c) 2004-2025 Simon Peter and AppImage contributors
- Source: <https://github.com/AppImage/type2-runtime/releases/tag/20251108>
- Licensed under the MIT License (text below).

## FFmpeg and Bundled Shared Libraries

Linux prebuilt bundles ship FFmpeg shared libraries (`libavcodec`, `libavformat`, `libavutil`,
`libswscale`, `libswresample`) and the codec/support libraries that only FFmpeg needs. The exact
FFmpeg version, configure flags (LGPL / GPL / GPLv3 / nonfree), enabled codec libraries, and
per-library license inventory for a given build are generated into `LICENSES-MANIFEST.md` and
`FFMPEG-BUILD-INFO.txt` inside each release bundle (`share/doc/zonda-ui/`).

Distribution terms for prebuilt FFmpeg binaries are governed by
`docs/adr/0004-ffmpeg-packaging-and-licensing.md` and `docs/blood/adr/0009-linux-bundles.md`.

## Bloodshot — MIT License

The blend modes and track mattes in `apps/render/composite.wgsl` (and its copy in `apps/render/composite_wgsl.blood`) are
ported from Bloodshot's `over`, `save_mask` and `coverage`, and changed to fit Zonda's passes. The reading of a color
table in `apps/render/cube_lut.wgsl` and the AgX view transform in `apps/render/agx_tone_map.wgsl` (and their copies in
`apps/render/*_wgsl.blood` and `pkg/data/`) are ported from Bloodshot's tetrahedral LUT sampling and `agx_ocio`. The AgX
port implements the published curve and matrices; no GPL code, such as Blender's, was copied.

- Copyright (c) 2026 Anomaly
- Source of `over`: <https://github.com/anomalyco/bloodshot/blob/8613e1b2be8d854e224f47a7673864a2d613a6a6/src/linux/display.wgsl.inc>
- Source of `save_mask` and `coverage`: <https://github.com/anomalyco/bloodshot/blob/8613e1b2be8d854e224f47a7673864a2d613a6a6/src/linux/shutter.wgsl.inc>
- Source of the color table sampling: <https://github.com/anomalyco/bloodshot/blob/a4f55c6098225d175e3d681ad64f7ac85bd5793b/src/linux/fx_color.h>, <https://github.com/anomalyco/bloodshot/blob/a4f55c6098225d175e3d681ad64f7ac85bd5793b/src/linux/fx_banks.c>
- Source of `agx_ocio`: <https://github.com/anomalyco/bloodshot/blob/a4f55c6098225d175e3d681ad64f7ac85bd5793b/src/mac/shaders/hdr_film.metal.inc>, <https://github.com/anomalyco/bloodshot/blob/a4f55c6098225d175e3d681ad64f7ac85bd5793b/src/gpu/color_transfer_abi.h>
- Licensed under the MIT License:

> Permission is hereby granted, free of charge, to any person obtaining a copy
> of this software and associated documentation files (the "Software"), to deal
> in the Software without restriction, including without limitation the rights
> to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
> copies of the Software, and to permit persons to whom the Software is
> furnished to do so, subject to the following conditions:
>
> The above copyright notice and this permission notice shall be included in all
> copies or substantial portions of the Software.
>
> THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
> IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
> FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
> AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
> LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
> OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
> SOFTWARE.
