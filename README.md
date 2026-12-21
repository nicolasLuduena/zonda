# Zonda

Zonda is a local-first, non-destructive creative studio and media composition workspace built in Rust, combining an exact rational/integer timeline (`zonda-time`), a single-GPU 120Hz desktop UI on `anomalyco/rune` (`zonda-ui`), in-process FFmpeg 9.1 decoding/export (`zonda-media`), Fluent BCP-47 localization, and agent-native Plugins, Skills, and ACP integration.

---

## Installation

### Linux (x64)

Two self-contained Linux x64 release formats are published on [GitHub Releases](https://github.com/nicolasLuduena/zonda/releases/latest) (both bundle FFmpeg 9.1 shared libraries and support Ed25519-signed in-app `rune-update` auto-updates):

#### Option 1: Per-User Bundle Installer (Recommended — GUI + CLI + Desktop Entry)

```bash
curl -fsSL https://github.com/nicolasLuduena/zonda/releases/latest/download/install-linux.sh | bash
```

- Verifies the SHA-256 checksum against `SHA256SUMS.txt` and installs into `~/.local/lib/zonda-ui` (**no root required**).
- Links `zonda-ui` (GUI) and `zonda` (CLI) into `~/.local/bin`, installs the Zonda app icon (`hicolor`) and `com.zonda.studio.desktop` launcher entry (`zonda://` URL scheme), and writes a `rune-update` receipt so in-app updates swap atomically.
- To install from a locally downloaded `.tar.zst` archive:
  ```bash
  ./install-linux.sh --archive ./zonda-<version>-linux-x64.tar.zst
  ```

#### Option 2: Portable Single-File AppImage

1. Download **`Zonda-<version>-x86_64.AppImage`** from [Releases](https://github.com/nicolasLuduena/zonda/releases/latest).
2. Make it executable and launch it:
   ```bash
   chmod +x ./Zonda-<version>-x86_64.AppImage
   ./Zonda-<version>-x86_64.AppImage
   ```
- When placed in a user-writable directory, in-app `rune-update` updates swap the AppImage atomically (with automatic fallback to `APPIMAGE_EXTRACT_AND_RUN=1` if FUSE is unavailable).

#### Verifying downloads (Linux)

```bash
sha256sum -c --ignore-missing SHA256SUMS.txt
```

---

### Windows (x64) — Recommended

1. Download **`Zonda-Setup-<version>-x64.exe`** from the [latest GitHub Release](https://github.com/nicolasLuduena/zonda/releases/latest).
2. Double-click the installer to install Zonda for your user account:
   - Installs into `%LOCALAPPDATA%\Programs\Zonda` (**no administrator rights or UAC prompt required**).
   - Creates a Start Menu shortcut, registers the `zonda://` URL scheme and Windows **Apps & features** entry, and launches Zonda automatically.
   - *(Note: while pre-release builds are not Authenticode-signed, Windows SmartScreen may prompt on first run — click **More info → Run anyway**.)*

#### Optional installer flags

```powershell
.\Zonda-Setup-0.2.0-x64.exe --desktop-shortcut   # also create a Desktop shortcut
.\Zonda-Setup-0.2.0-x64.exe --dir "D:\Apps\Zonda" # install to a custom folder
.\Zonda-Setup-0.2.0-x64.exe --quiet --no-launch   # silent install without launching
```

#### Portable ZIP (Windows x64)

If you prefer a portable folder with no Start Menu or registry entries:

1. Download **`zonda-<version>-windows-x64-portable.zip`** from [Releases](https://github.com/nicolasLuduena/zonda/releases/latest).
2. Extract the archive and run **`Zonda.exe`**.

#### Verifying downloads

Every release includes `SHA256SUMS.txt`. On Windows PowerShell:

```powershell
Get-FileHash .\Zonda-Setup-<version>-x64.exe -Algorithm SHA256
```

---

### Automatic Updates

Installed copies of Zonda include built-in **`rune-update`** auto-updates:

- Zonda periodically checks GitHub Releases (`latest.json`), verifies the **Ed25519 signature** and monotonic release sequence, and downloads/stages verified updates in the background (with binary delta patches where available).
- When an update is ready, an **Update v\<version\>** button appears in the top bar. Clicking it (or quitting Zonda when idle) gracefully stops `zondad`, atomically swaps the bundle, and relaunches into the new version (with automatic rollback if the new build fails to start).
- Active export jobs are never interrupted—Zonda waits until exports finish before restarting.
- To disable automatic update checks, set the environment variable `ZONDA_DISABLE_AUTOUPDATE=1`.

---

### Uninstalling

#### Linux

```bash
~/.local/lib/zonda-ui/bin/zonda-ui --uninstall-linux
# Or via the installer script (also cleans up ~/.local/bin/zonda):
curl -fsSL https://github.com/nicolasLuduena/zonda/releases/latest/download/install-linux.sh | bash -s -- --uninstall
```

#### Windows

Open **Settings → Apps → Installed apps → Zonda → Uninstall**, or run:

```powershell
"$env:LOCALAPPDATA\Programs\Zonda\Zonda.exe" --uninstall
```

---

## Building from Source (Linux, macOS, Windows)

### Prerequisites

- **Rust toolchain:** `1.99.1` (pinned in [`rust-toolchain.toml`](rust-toolchain.toml))
- **FFmpeg 9.x SDK** (`libavcodec >= 63`, `libavformat`, `libavutil`, `libswscale`, `libswresample`), `pkg-config`, and **`libclang`** (for `ffmpeg-next` / `bindgen`)

### Run locally

```bash
# Build and launch zonda-ui + zondad (Linux/macOS helper script)
./scripts/run.sh --release

# Or build directly with Cargo
cargo build --release -p zonda-ui -p zondad -p zonda
```

---

## Releasing & Changesets

Zonda tracks user-facing release notes with changesets under [`.changesets/`](.changesets/README.md):

1. Add a changeset file in your PR:
   ```bash
   python3 scripts/release-changeset.py add --bump minor --slug my-feature --summary "Describe the user-facing change."
   ```
2. Preview the upcoming version bump and notes:
   ```bash
   python3 scripts/release-changeset.py status
   ```
3. Cut a release via the **Prepare Release** workflow (`.github/workflows/release-changeset.yml`) or `python3 scripts/release-changeset.py prepare`, merge the Release PR, and push the version tag (`git tag vX.Y.Z && git push origin vX.Y.Z`) to build, sign, and publish the release to GitHub Releases.

See [`CHANGELOG.md`](CHANGELOG.md) for release history and [`AGENTS.md`](AGENTS.md) for architecture and verification conventions.
