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
