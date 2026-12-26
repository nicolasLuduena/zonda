# 0009. What the Linux bundles hold, and the oldest system they run on

## Context

Zonda comes as a `.tar.zst` archive with an installer and as an AppImage. Both hold the same files, which
`packaging/linux/stage-bundle.sh` puts together. The programs link FFmpeg 9, which few systems have, and
libraries that every desktop has.

## Decision

- **We bundle FFmpeg and what only it needs**: its codecs, and the libraries it reads SVG and XML with.
- **All else comes from the system**, and so does everything that those libraries need: glibc, libstdc++,
  libcurl, PipeWire, Wayland, xcb, xkbcommon, fontconfig, FreeType, HarfBuzz, GLib, systemd. They talk to the
  system's compositor, sound server, fonts, certificates and GPU drivers. An older copy of ours would also take
  its place in those drivers.
- **The programs find their libraries by `DT_RPATH`, `$ORIGIN/../lib`.** Nothing sets `LD_LIBRARY_PATH`, which
  the agents and tools that Zonda starts would inherit.
- **The oldest system is Ubuntu 26.04, or any other with glibc 2.43**, with an x86-64 processor that has AVX2.
  Built on Ubuntu 26.04, the programs and FFmpeg use functions of glibc 2.43, and the system libraries must be
  no older than those of the build. The release build fails when a file needs a newer glibc.
- **The version is `VERSION` in `pkg/proto/version.blood`.** The programs, the bundles and the release scripts
  read it there.
- **Nothing leaves the build machine yet.** ADR-0004 (`docs/adr/`) asks for a decision on FFmpeg's licence before
  prebuilt programs are published. CI's FFmpeg is a GPL build with x264 and x265. The release workflow builds
  and tests the bundles, and neither uploads nor publishes them until its `FFMPEG_LICENCE_ADR` names the ADR
  that decides.

## Rejected

- **Building on an older Ubuntu.** It would run on more systems, but CI tests the programs on 26.04, and the
  setup is made for it. It can be done later without changing the bundles.
- **Bundling everything.** Sound, fonts and GPU drivers break when their libraries don't match the system's.
