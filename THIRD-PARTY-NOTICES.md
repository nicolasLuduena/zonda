# Third-Party Notices

Works of others that are part of Zonda's own programs. What comes with the Blood packages is listed in
[pkg/vendor/THIRD-PARTY-NOTICES.md](pkg/vendor/THIRD-PARTY-NOTICES.md) and
[vendor/blood/THIRD-PARTY-NOTICES.md](vendor/blood/THIRD-PARTY-NOTICES.md).

## FFmpeg — GNU Lesser General Public License (LGPL)

Prebuilt Zonda releases dynamically link LGPL-only FFmpeg shared libraries (built without `--enable-gpl`,
without `--enable-nonfree`, and without GPL codecs such as `libx264` or `libx265`). Full license terms
accompany every prebuilt release bundle as `LICENSE-FFMPEG.txt`; see
[docs/adr/0006-ffmpeg-release-licensing.md](docs/adr/0006-ffmpeg-release-licensing.md) for exact configure
flags and per-platform build provenance.

- **Linux x64 & macOS arm64:** FFmpeg 9.0.2 (LGPLv3 on Linux x64 via `--enable-version3` for Apache-2.0
  `libopencore-amrnb`; LGPLv2.1+ on macOS arm64)
  - Source: <https://ffmpeg.org/releases/ffmpeg-9.0.2.tar.xz>
  - SHA-256: `8c3850283eb25fa026482078a04051e0be17347b09ef81a0849bec15a96e002e`
- **Windows x64:** FFmpeg 9.1 LGPL shared build (`FFmpeg-Builds` `autobuild-2026-11-30-12-45`, LGPLv3)
  - Release archive: <https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/download/autobuild-2026-11-30-12-45/ffmpeg-n9.1-7-gb19b76de55-win64-lgpl-shared-9.1.zip>
  - SHA-256: `6a8af335105d39a89a4314b03d913e5e2d37a54301ba3c88e9d4a02b04fdced7`
  - Upstream FFmpeg source: <https://ffmpeg.org/download.html>
- **Cisco OpenH264:** Dynamically linked by LGPL FFmpeg as the software H.264 encoder fallback under the
  BSD-2-Clause License (<https://github.com/cisco/openh264>).
- **Linux release manifest:** Each Linux release bundle also includes generated `LICENSES-MANIFEST.md`,
  `LICENSES-MANIFEST.json`, and `FFMPEG-BUILD-INFO.txt` under `share/doc/zonda-ui/` listing the exact
  linked FFmpeg configure flags and every bundled shared library.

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

## Starter Library — CC0 1.0 and public domain

`packaging/library/` holds the sounds and stickers that come with Zonda's releases, in
`share/zonda-ui/library/` (Linux and Windows) and `Zonda.app/Contents/Resources/library/` (macOS). They are
free to use for anything, without credit. The text of CC0 1.0 is there too, as
[LICENSE-CC0-1.0.txt](packaging/library/LICENSE-CC0-1.0.txt).

- **Kenney's sounds** come from his Starter Kits on GitHub, whose READMEs say: "Assets included in this package
  (2D sprites, 3D models and sound effects) are CC0 licensed". The skid is by Landeplage and "also CC0 licensed".
- **The recordings of the U.S. National Park Service** (NPS) come from the Yellowstone sound library, which says:
  "The files available here were recorded in the park and are in the public domain. They may be downloaded and
  used without limitation; however, please credit the "National Park Service" where appropriate." "Thunder and
  rain" is the first 30 seconds of its recording; all other files are unchanged.
- **The stickers** are Openclipart's own 800-pixel PNGs. It says: "Every clipart on Openclipart is released under
  the Creative Commons Zero 1.0 Public Domain Dedication". The smaller pictures for the list were made from them.

| Title | Kind | Author | Source | Licence | Checked |
|---|---|---|---|---|---|
| Break | sound | Kenney | <https://github.com/KenneyNL/Starter-Kit-3D-Platformer/blob/3fa8a04b1c01ab23db43123d4ce814a34c3fc7f0/sounds/break.ogg> | [CC0-1.0](https://github.com/KenneyNL/Starter-Kit-3D-Platformer/blob/3fa8a04b1c01ab23db43123d4ce814a34c3fc7f0/README.md) | 2026-12-28 |
| Car engine | sound | Kenney | <https://github.com/KenneyNL/Starter-Kit-Racing/blob/2f2e5f2646dda89cb21d4e8539bab60c6e955dc8/audio/engine.ogg> | [CC0-1.0](https://github.com/KenneyNL/Starter-Kit-Racing/blob/2f2e5f2646dda89cb21d4e8539bab60c6e955dc8/README.md) | 2026-12-28 |
| Check mark | sticker | leandrosciola | <https://openclipart.org/detail/348732/check-icon> | [CC0-1.0](https://openclipart.org/share) | 2026-12-28 |
| Coin | sound | Kenney | <https://github.com/KenneyNL/Starter-Kit-3D-Platformer/blob/3fa8a04b1c01ab23db43123d4ce814a34c3fc7f0/sounds/coin.ogg> | [CC0-1.0](https://github.com/KenneyNL/Starter-Kit-3D-Platformer/blob/3fa8a04b1c01ab23db43123d4ce814a34c3fc7f0/README.md) | 2026-12-28 |
| Confetti | sticker | mi_brami | <https://openclipart.org/detail/166721/confetti> | [CC0-1.0](https://openclipart.org/share) | 2026-12-28 |
| Crackling fire | sound | NPS/Jennifer Jerrett | <https://www.nps.gov/yell/learn/photosmultimedia/sounds-fire.htm> | [Public domain](https://www.nps.gov/yell/learn/photosmultimedia/soundlibrary.htm) | 2026-12-28 |
| Dawn birdsong | sound | NPS/Jennifer Jerrett | <https://www.nps.gov/yell/learn/photosmultimedia/sounds-dawnchorus.htm> | [Public domain](https://www.nps.gov/yell/learn/photosmultimedia/soundlibrary.htm) | 2026-12-28 |
| Exclamation mark | sticker | Manuela | <https://openclipart.org/detail/297358/exclamation-mark> | [CC0-1.0](https://openclipart.org/share) | 2026-12-28 |
| Flame | sticker | ginkgo | <https://openclipart.org/detail/249612/another-fire-flame> | [CC0-1.0](https://openclipart.org/share) | 2026-12-28 |
| Footsteps | sound | Kenney | <https://github.com/KenneyNL/Starter-Kit-3D-Platformer/blob/3fa8a04b1c01ab23db43123d4ce814a34c3fc7f0/sounds/walking.ogg> | [CC0-1.0](https://github.com/KenneyNL/Starter-Kit-3D-Platformer/blob/3fa8a04b1c01ab23db43123d4ce814a34c3fc7f0/README.md) | 2026-12-28 |
| Gear change | sound | Kenney | <https://github.com/KenneyNL/Starter-Kit-FPS/blob/185fd2326d74a5cf858cffc616f87cf9696f9cc0/sounds/weapon_change.ogg> | [CC0-1.0](https://github.com/KenneyNL/Starter-Kit-FPS/blob/185fd2326d74a5cf858cffc616f87cf9696f9cc0/README.md) | 2026-12-28 |
| Gift box | sticker | Wuzzy | <https://openclipart.org/detail/240382/flat-gift-box-gradient-based> | [CC0-1.0](https://openclipart.org/share) | 2026-12-28 |
| Gold star | sticker | klainen | <https://openclipart.org/detail/168141/gold-star> | [CC0-1.0](https://openclipart.org/share) | 2026-12-28 |
| Happy cloud | sticker | Mahua_Sarkar | <https://openclipart.org/detail/281571/baby-cloud> | [CC0-1.0](https://openclipart.org/share) | 2026-12-28 |
| Impact | sound | Kenney | <https://github.com/KenneyNL/Starter-Kit-Racing/blob/2f2e5f2646dda89cb21d4e8539bab60c6e955dc8/audio/impact.ogg> | [CC0-1.0](https://github.com/KenneyNL/Starter-Kit-Racing/blob/2f2e5f2646dda89cb21d4e8539bab60c6e955dc8/README.md) | 2026-12-28 |
| Jump | sound | Kenney | <https://github.com/KenneyNL/Starter-Kit-3D-Platformer/blob/3fa8a04b1c01ab23db43123d4ce814a34c3fc7f0/sounds/jump.ogg> | [CC0-1.0](https://github.com/KenneyNL/Starter-Kit-3D-Platformer/blob/3fa8a04b1c01ab23db43123d4ce814a34c3fc7f0/README.md) | 2026-12-28 |
| Laser blast | sound | Kenney | <https://github.com/KenneyNL/Starter-Kit-FPS/blob/185fd2326d74a5cf858cffc616f87cf9696f9cc0/sounds/blaster.ogg> | [CC0-1.0](https://github.com/KenneyNL/Starter-Kit-FPS/blob/185fd2326d74a5cf858cffc616f87cf9696f9cc0/README.md) | 2026-12-28 |
| Lightning bolt | sticker | NicholasJudy456 | <https://openclipart.org/detail/257626/lightning-bolt> | [CC0-1.0](https://openclipart.org/share) | 2026-12-28 |
| Match | sound | Kenney | <https://github.com/KenneyNL/Starter-Kit-Match-3/blob/4ddb3d2a50cbf247c79cafe9e7884d7d8f99c012/sounds/tile-match.ogg> | [CC0-1.0](https://github.com/KenneyNL/Starter-Kit-Match-3/blob/4ddb3d2a50cbf247c79cafe9e7884d7d8f99c012/README.md) | 2026-12-28 |
| Music note | sticker | Benjo2000 | <https://openclipart.org/detail/239751/music-note-on-yellow-cyrcle> | [CC0-1.0](https://openclipart.org/share) | 2026-12-28 |
| Place down | sound | Kenney | <https://github.com/KenneyNL/Starter-Kit-City-Builder/blob/4535092b740b378b700efd9df9e27a631815b84a/sounds/placement-a.ogg> | [CC0-1.0](https://github.com/KenneyNL/Starter-Kit-City-Builder/blob/4535092b740b378b700efd9df9e27a631815b84a/README.md) | 2026-12-28 |
| Question mark | sticker | barnheartowl | <https://openclipart.org/detail/280803/slightly-styled-question-mark> | [CC0-1.0](https://openclipart.org/share) | 2026-12-28 |
| Rainbow | sticker | anarres | <https://openclipart.org/detail/182639/rainbow> | [CC0-1.0](https://openclipart.org/share) | 2026-12-28 |
| Raven call | sound | NPS/David Restivo | <https://www.nps.gov/yell/learn/photosmultimedia/sounds-raven.htm> | [Public domain](https://www.nps.gov/yell/learn/photosmultimedia/soundlibrary.htm) | 2026-12-28 |
| Red arrow | sticker | qubodup | <https://openclipart.org/detail/330152/red-arrow> | [CC0-1.0](https://openclipart.org/share) | 2026-12-28 |
| Red heart | sticker | Sicabol | <https://openclipart.org/detail/3241/heart> | [CC0-1.0](https://openclipart.org/share) | 2026-12-28 |
| Remove | sound | Kenney | <https://github.com/KenneyNL/Starter-Kit-City-Builder/blob/4535092b740b378b700efd9df9e27a631815b84a/sounds/removal-a.ogg> | [CC0-1.0](https://github.com/KenneyNL/Starter-Kit-City-Builder/blob/4535092b740b378b700efd9df9e27a631815b84a/README.md) | 2026-12-28 |
| Robot destroyed | sound | Kenney | <https://github.com/KenneyNL/Starter-Kit-FPS/blob/185fd2326d74a5cf858cffc616f87cf9696f9cc0/sounds/enemy_destroy.ogg> | [CC0-1.0](https://github.com/KenneyNL/Starter-Kit-FPS/blob/185fd2326d74a5cf858cffc616f87cf9696f9cc0/README.md) | 2026-12-28 |
| Speech bubble | sticker | iwanPlays | <https://openclipart.org/detail/348923/cartoon-speech-bubble> | [CC0-1.0](https://openclipart.org/share) | 2026-12-28 |
| Swap | sound | Kenney | <https://github.com/KenneyNL/Starter-Kit-Match-3/blob/4ddb3d2a50cbf247c79cafe9e7884d7d8f99c012/sounds/tile-swap.ogg> | [CC0-1.0](https://github.com/KenneyNL/Starter-Kit-Match-3/blob/4ddb3d2a50cbf247c79cafe9e7884d7d8f99c012/README.md) | 2026-12-28 |
| Thought bubble | sticker | pascallapalme | <https://openclipart.org/detail/38593/speech-bubble> | [CC0-1.0](https://openclipart.org/share) | 2026-12-28 |
| Thumbs up | sticker | qubodup | <https://openclipart.org/detail/349028/simple-green-thumbs-up-circle> | [CC0-1.0](https://openclipart.org/share) | 2026-12-28 |
| Thunder and rain | sound | NPS/Jennifer Jerrett | <https://www.nps.gov/yell/learn/photosmultimedia/sounds-thunder.htm> | [Public domain](https://www.nps.gov/yell/learn/photosmultimedia/soundlibrary.htm) | 2026-12-28 |
| Tile landing | sound | Kenney | <https://github.com/KenneyNL/Starter-Kit-Match-3/blob/4ddb3d2a50cbf247c79cafe9e7884d7d8f99c012/sounds/tile-land.ogg> | [CC0-1.0](https://github.com/KenneyNL/Starter-Kit-Match-3/blob/4ddb3d2a50cbf247c79cafe9e7884d7d8f99c012/README.md) | 2026-12-28 |
| Town ambience | sound | Kenney | <https://github.com/KenneyNL/Starter-Kit-City-Builder/blob/4535092b740b378b700efd9df9e27a631815b84a/sounds/ambience.ogg> | [CC0-1.0](https://github.com/KenneyNL/Starter-Kit-City-Builder/blob/4535092b740b378b700efd9df9e27a631815b84a/README.md) | 2026-12-28 |
| Trophy | sticker | sheikh_tuhin | <https://openclipart.org/detail/48937/trophy> | [CC0-1.0](https://openclipart.org/share) | 2026-12-28 |
| Typing bubble | sticker | qubodup | <https://openclipart.org/detail/355113/rounded-hand-drawn-speech-bubble-left-dot-dot-dot> | [CC0-1.0](https://openclipart.org/share) | 2026-12-28 |
| Tyre skid | sound | Landeplage | <https://github.com/KenneyNL/Starter-Kit-Racing/blob/2f2e5f2646dda89cb21d4e8539bab60c6e955dc8/audio/skid.ogg> | [CC0-1.0](https://github.com/KenneyNL/Starter-Kit-Racing/blob/2f2e5f2646dda89cb21d4e8539bab60c6e955dc8/README.md) | 2026-12-28 |
| Winged heart | sticker | pixabella | <https://openclipart.org/detail/21341/gold-heart-with-pink-wings> | [CC0-1.0](https://openclipart.org/share) | 2026-12-28 |
| Yellow arrow | sticker | qubodup | <https://openclipart.org/detail/330156/yellow-arrow> | [CC0-1.0](https://openclipart.org/share) | 2026-12-28 |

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

Zonda is compiled with Blood `0.0.25` (`tools/fetch-toolchain`) and vendors Blood's pure packages
under `pkg/vendor/` (`ansi`, `audio`, `bsqlite`, `color`, `html`, `http`, `image`, `lua`, `md`,
`motion`, `noise`, `schedule`, `svg`, `tls`, `verify`, `walk`, `watch`, `xml`) and `vendor/blood/`
(`abi`, `ui` with Zonda's Linux host patch).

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

## Microsoft Visual C++ Redistributable (Windows Installer) — Microsoft Distributable Code

The Windows x64 Inno Setup installer (`Zonda-<version>-windows-x64-setup.exe`) bundles Microsoft's
official, unmodified `vc_redist.x64.exe` (Microsoft Visual C++ 2015–2022 Redistributable for x64)
sourced from Visual Studio's `VC\Redist\MSVC` distributable files and verified against Microsoft's
Authenticode signature before packaging. It is executed only when an adequate x64 Visual C++ runtime
is absent on the target Windows system.

- Copyright (c) Microsoft Corporation
- Redistributed unmodified under the Microsoft Visual Studio Distributable Code terms
  (<https://learn.microsoft.com/en-us/visualstudio/releases/2022/redistribution>).

## Mozilla CA Certificate Bundle (`curl-ca-bundle.crt`) — MPL-2.0

Prebuilt Windows releases stage the Mozilla CA certificate bundle extracted by curl as
`bin/curl-ca-bundle.crt` alongside `libcurl-x64.dll` so TLS verification succeeds on fresh
Windows installations before Windows Automatic Root Certificates Update populates the local
`ROOT` certificate store.

- Source: <https://curl.se/ca/cacert-2026-12-03.pem> (extracted from Mozilla NSS `certdata.txt`)
- SHA-256: `e356a5219f234da64b8589947e3a6f1ed9fc0906358c8d354d804bf3c0ff2f12`
- Licensed under the Mozilla Public License, Version 2.0 (<https://www.mozilla.org/en-US/MPL/2.0/>)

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

---

### Bundled Agent Identification Marks (`apps/kit/icons.blood`)

Zonda bundles minimal single-color geometric vector marks locally in
`apps/kit/icons.blood` (`Icon.AgentClaude`, `Icon.AgentOpenAi`, `Icon.AgentGemini`,
`Icon.AgentOpenCode`) to identify connected ACP agent harnesses offline with zero
runtime network fetches.

- **Claude** (`Icon.AgentClaude`) — Anthropic, PBC. Reference:
  `https://www.anthropic.com` / Anthropic brand guidelines. Proprietary trademark
  (all rights reserved by Anthropic, PBC); bundled as a minimal single-color
  geometric mark strictly for nominative compatibility identification.
- **OpenAI / Codex** (`Icon.AgentOpenAi`) — OpenAI, Inc. Reference:
  `https://openai.com/brand`. Proprietary trademark (all rights reserved by
  OpenAI, Inc.); bundled as a minimal single-color geometric mark strictly for
  nominative compatibility identification.
- **Google Gemini** (`Icon.AgentGemini`) — Google LLC. Reference:
  `https://gemini.google.com` and `https://about.google/brand-resource-center/`.
  Proprietary trademark (all rights reserved by Google LLC); bundled as a minimal
  single-color geometric mark strictly for nominative compatibility identification.
- **OpenCode** (`Icon.AgentOpenCode`) — SST / Anomaly Innovations, Inc. Reference:
  `https://github.com/anomalyco/opencode` (project licensed under the MIT License;
  brand marks remain property of Anomaly Innovations, Inc.); bundled as a minimal
  single-color geometric mark strictly for nominative compatibility identification.

All product names, logos, and marks are property of their respective owners and
are used nominatively solely to indicate compatibility with external ACP agents
chosen by the user; no endorsement or trademark redistribution licence is implied.
