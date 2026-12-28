# Zonda

Zonda is a local-first, non-destructive creative studio and media composition workspace built in Blood (`0.0.25`), combining an exact rational/integer timeline (`pkg/time`), a GPU-accelerated 120Hz desktop UI (`apps/zonda_ui`), in-process FFmpeg decoding/export (`apps/frames`, `apps/encode`, `apps/mix`, `apps/export`), Fluent BCP-47 localization (`pkg/i18n`), a local daemon (`apps/zondad`), CLI (`apps/zonda_cli`), and agent-native Plugins, Skills, and ACP integration.

---

## Download & Install

Prebuilt binaries for Windows, macOS, and Linux are published on the [GitHub Releases](https://github.com/nicolasLuduena/zonda/releases/latest) page. Every release includes a `SHA256SUMS.txt` file for verifying downloads.

### Windows (x64)

- **Installer (recommended):** Download and run `Zonda-<version>-windows-x64-setup.exe`. It installs per-user by default (no admin required), creates Start Menu and Desktop shortcuts, adds the `zonda` CLI to your user `PATH`, and registers the `zonda://` protocol handler.
  - *Unsigned builds:* If Windows Defender SmartScreen displays "Windows protected your PC", click **More info** → **Run anyway**.
- **Portable archive:** Download and extract `zonda-<version>-windows-x64.zip`, then run `bin\zonda-ui.exe` (or `bin\zonda.exe` from a terminal).

### macOS (Apple Silicon / arm64)

- **Disk image (recommended):** Download `Zonda-<version>-arm64.dmg`, open it, and drag **Zonda.app** into **Applications**.
  - *Unsigned / ad-hoc builds:* On first launch, Control-click (right-click) **Zonda.app** → **Open** → **Open** to bypass Gatekeeper, or run `xattr -cr /Applications/Zonda.app` in Terminal.
- **Tarball:** Download and extract `zonda-<version>-macos-arm64.tar.zst` to get `Zonda.app`.

### Linux (x64)

- **AppImage:** Download `Zonda-<version>-x86_64.AppImage`, mark it executable, and run it:
  ```bash
  chmod +x Zonda-<version>-x86_64.AppImage
  ./Zonda-<version>-x86_64.AppImage
  ```
- **Per-user installer:** Install into `~/.local/lib/zonda-ui` with desktop entry, icons, and `~/.local/bin/{zonda-ui,zonda}` symlinks:
  ```bash
  curl -fsSL https://github.com/nicolasLuduena/zonda/releases/latest/download/install-linux.sh | bash
  ```

---

## Building & Running from Source (Linux x64)

### Prerequisites

- Linux x64 with AVX2
- System development libraries for the window host and FFmpeg: `wayland-client`, `xcb`, `xcb-randr`, `xkbcommon`, `freetype2`, `harfbuzz`, `fontconfig`, `libavcodec`, `libavformat`, `libavutil`, `libswscale`, `libswresample`, and `pkg-config`
- `tools/blood` automatically fetches the pinned Blood `0.0.25` toolchain, `wgpu-native`, and pinned HarfBuzz into `${ZONDA_BLOOD_CACHE:-$HOME/.cache/zonda}` on first run.

### Build and launch

```bash
# Build and launch zonda_ui + zondad (optimized build for 120Hz playback)
./scripts/run.sh --release

# Or build binaries directly
tools/blood build --release zondad.main -o out/zondad
tools/blood build --release zonda_ui.main -o out/zonda_ui
tools/blood build --release zonda_cli.main -o out/zonda_cli
```

### Running tests

```bash
# The mock agent that some ACP acceptance tests in pkg/ start (from the repo root; again after changing apps/mock_acp)
tools/blood build mock_acp.main -o out/zonda-mock-acp

# Pure packages (fastest — loads only pkg/)
(cd pkg && ../tools/blood test)

# App / FFI packages (run from repo root)
tools/blood test apps/render apps/text apps/media_import apps/mock_acp apps/zondad apps/zonda_ui

# apps/media_import makes a file of each media format with the `ffmpeg` program: it needs a full build,
# with encoders such as libx264, libx265, libvpx, libaom, libtheora, libopencore-amrnb and libgsm

# Multi-client daemon soak test
harness/soak/run check out/zondad

# C sanitizer suites (ASan+LSan+UBSan and TSan across all native C layers; see tools/sanitizers/README.md)
tools/check-c-sanitizers

# Live studio soak (zonda_ui + zondad + Sway desk; see harness/soak/README.md)
harness/soak/run studio out/zondad --ui out/zonda_ui --mock-acp out/zonda-mock-acp --minutes 60
```

---

## Architecture & Docs

- [`AGENTS.md`](AGENTS.md) — Workspace layout, build/test commands, `tools/desk` headless Sway runner, and Blood conventions
- [`GLOSSARY.md`](GLOSSARY.md) — Canonical domain terminology
- [`docs/adr/`](docs/adr/README.md) — Domain architecture ADRs
- [`docs/library-publishing.md`](docs/library-publishing.md) — How to add, approve, publish and remove Library items
- [`docs/blood/`](docs/blood/) — Blood implementation ADRs (`docs/blood/adr/`) and port reports
- [`tools/sanitizers/README.md`](tools/sanitizers/README.md) — C sanitizer runner (`tools/check-c-sanitizers`), coverage, and third-party suppression policy
- [`CHANGELOG.md`](CHANGELOG.md) — Release history
