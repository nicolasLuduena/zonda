# Clean-System Testing & Manual Verification Scope (Track G / #217)

This document covers what automated Linux release verification checks (`packaging/linux/test-containers.sh`,
`packaging/linux/verify-reproducible.sh`, `packaging/linux/audit-licenses.py`) and what still requires
human real-hardware sign-off in **#217**.

## Automated Checks

### 1. License & ADR-0004 Audit (`packaging/linux/audit-licenses.py`)

Run automatically by `packaging/linux/stage-bundle.sh` into `<stage>/share/doc/zonda-ui/`:

- `LICENSES-MANIFEST.md` and `LICENSES-MANIFEST.json` — complete inventory of the exact linked FFmpeg build
  and its configure flags (`--enable-gpl`, `--enable-version3`, `--enable-nonfree`, codec libraries),
  bundled shared libraries, fonts (`Noto-COLRv1.ttf`, `Liberation*.ttf`), HarfBuzz (`13.0.0` + patch),
  `wgpu-native` (`v29.0.1.1`), Blood runtime and vendored packages, and AppImage `type2-runtime`.
- `FFMPEG-BUILD-INFO.txt` — machine-parseable FFmpeg version, effective license tier, flags, and ADR-0004 status.
- Refuses any `--enable-nonfree` build (exit 1).
- Reports any conflict with `docs/adr/0004-ffmpeg-packaging-and-licensing.md` (e.g., GPLv3+ CI FFmpeg without a
  maintainer follow-up ADR in `FFMPEG_LICENCE_ADR`) to the maintainer instead of silently deciding it.

### 2. Reproducible Packaging Check (`packaging/linux/verify-reproducible.sh`)

```bash
# Full double-compile + double-stage check from the same commit:
packaging/linux/verify-reproducible.sh --runtime /path/to/runtime-x86_64

# Packaging-only check (reuses prebuilt out/ binaries, runs in seconds):
packaging/linux/verify-reproducible.sh --skip-compile --bin-dir out --runtime /path/to/runtime-x86_64
```

Uses a fixed `SOURCE_DATE_EPOCH` (defaulting to the `HEAD` commit timestamp), GNU tar with sorted entries,
numeric `0:0` ownership, single-threaded `zstd -T1`, and deterministic `mksquashfs -processors 1 -mkfs-time -all-time`.
If any file differs across the two passes, the script reports the exact file, byte offset, and ELF note diff.

### 3. Clean-Container Smoke Test (`packaging/linux/test-containers.sh`)

```bash
packaging/linux/test-containers.sh \
  --archive out/bundle/release/zonda-*-linux-x64.tar.zst \
  --appimage out/bundle/release/Zonda-*-x86_64.AppImage \
  --distros ubuntu,fedora,arch
```

Runs inside clean Ubuntu (`ubuntu:26.04`), Fedora (`fedora:44`), and Arch (`archlinux:latest`) containers
matching ADR-0009's glibc 2.43 baseline, with **only** minimal runtime desktop libraries installed (no FFmpeg,
no compilers, no `-dev`/`-devel` packages, no host `$HOME`). Verifies:

- Archive installation (`install-linux.sh`), binary startup (`zonda --version`, `zonda doctor --json`,
  `zonda doctor --report`, `zondad --help`, `zonda-ui --help`), and clean uninstallation.
- AppImage startup (`APPIMAGE_EXTRACT_AND_RUN=1`) and extracted bundle inspection.
- `ldd` resolution: zero `not found` libraries and every bundled library resolves from `$ORIGIN/../lib`.
- `readelf -d`: `DT_RPATH=$ORIGIN/../lib` on binaries, empty RPATH/RUNPATH on bundled libraries.
- Zero developer/host paths in staged metadata, docs, or `zonda doctor --report` output.
- Complete third-party notices and license manifest present in `share/doc/zonda-ui/`.

---

## What Containers Cannot Verify (Manual Testing Checklist for #217)

Clean Linux containers do not provide a live graphical compositor, real hardware GPU, physical audio devices,
or desktop session portals. The following items MUST be verified manually on real Linux desktops as part of
**#217 (Part 2 — Human Real-Hardware Sign-Off)**:

1. **Real Wayland & X11 compositors:** Window creation, resizing, decorations, HiDPI / fractional scaling
   (`1.0×`, `1.25×`, `1.5×`, `2.0×`), multi-monitor drag, and clipboard/drag-and-drop on Sway, Hyprland,
   GNOME (Mutter), KDE Plasma (KWin), and X11 fallback.
2. **Real hardware GPU / Vulkan driver:** Hardware-accelerated adapter selection (AMD RADV, Intel ANV,
   NVIDIA proprietary), 120 Hz presentation frame pacing (`0 frames > 8.33 ms`), surface resize without
   device loss, and zero fallback to `llvmpipe` / `lavapipe`.
3. **Real sound server & physical A/V sync:** PipeWire and PulseAudio output routing, smooth fade-in/out on
   play/pause/seek without clicks or underruns, and real-world lip-sync on built-in speakers and Bluetooth
   headphones.
4. **Native `xdg-desktop-portal` file dialogs:** Opening projects, importing media, and choosing export
   destinations through the host desktop's GTK/KDE/Hyprland portal (including Escape cancellation).
5. **IME, dead keys & keyboard layouts:** Non-ASCII input (`á é í ó ú ñ ¿ ¡`) in text fields and canvas text
   on real compositor keymaps.
6. **AppImage FUSE mount mode:** Launching the `.AppImage` directly via `/dev/fuse` (without
   `APPIMAGE_EXTRACT_AND_RUN=1`) on desktop systems with FUSE 2/3 installed, plus desktop menu/icon integration
   and `zonda://` URL scheme handling after `install-linux.sh`.
7. **External tools on a real user desktop:** Real `whisper-cli` transcription with a local GGML model and
   real ACP agent sessions (`claude-code`, `gemini-cli`, `codex`, `opencode`) via `zondad`.
