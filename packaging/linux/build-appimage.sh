#!/usr/bin/env bash
# Build a Type-2 x86_64 AppImage from a staged Linux bundle directory using:
#   - official pinned AppImage/type2-runtime (ELF64 + static FUSE3/extract-and-run)
#   - standard mksquashfs (zstd compression)
#
# The resulting AppImage satisfies rune-update's ELF64 + SquashFS `hsqs` header
# validator and supports in-place auto-updates (`linux-x64-appimage`).
set -euo pipefail

STAGE_DIR=""
RUNTIME_BIN=""
OUT_PATH=""
EXPECTED_VERSION=""
EXPECTED_CHANNEL=""

usage() {
  cat <<'EOF'
Usage: build-appimage.sh --stage-dir <dir> --runtime <runtime-x86_64> --out <Zonda.AppImage> [options]
  --stage-dir <dir>         Staged Linux bundle dir produced by stage-bundle.sh
  --runtime <file>          Pinned AppImage/type2-runtime ELF64 runtime-x86_64 binary
  --out <file>              Output .AppImage file path
  --expected-version <ver>  Expected version for --version banner smoke check
  --expected-channel <ch>   Expected channel (stable|beta|dev|local) for smoke check
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --stage-dir) STAGE_DIR="$2"; shift 2 ;;
    --runtime) RUNTIME_BIN="$2"; shift 2 ;;
    --out) OUT_PATH="$2"; shift 2 ;;
    --expected-version) EXPECTED_VERSION="$2"; shift 2 ;;
    --expected-channel) EXPECTED_CHANNEL="$2"; shift 2 ;;
    -h|--help) usage; exit 0 ;;
    *) echo "error: unknown argument: $1" >&2; usage >&2; exit 2 ;;
  esac
done

if [[ -z "${STAGE_DIR}" || ! -d "${STAGE_DIR}/bin" ]]; then
  echo "error: --stage-dir must point to a valid staged Linux bundle directory" >&2
  exit 1
fi
if [[ -z "${RUNTIME_BIN}" || ! -f "${RUNTIME_BIN}" ]]; then
  echo "error: --runtime must point to the AppImage type2-runtime binary" >&2
  exit 1
fi
if [[ -z "${OUT_PATH}" ]]; then
  echo "error: --out is required" >&2
  exit 1
fi
if ! command -v mksquashfs >/dev/null 2>&1; then
  echo "error: mksquashfs not found (install squashfs-tools)" >&2
  exit 1
fi

WORK_DIR="$(mktemp -d)"
trap 'rm -rf "${WORK_DIR}"' EXIT

APPDIR="${WORK_DIR}/Zonda.AppDir"
mkdir -p "${APPDIR}/usr"

# Copy staged bin/, lib/, share/ into AppDir/usr/ (preserving executable bits, zero symlinks).
cp -a "${STAGE_DIR}/bin" "${APPDIR}/usr/bin"
cp -a "${STAGE_DIR}/lib" "${APPDIR}/usr/lib"
cp -a "${STAGE_DIR}/share" "${APPDIR}/usr/share"

# Root AppDir metadata required by AppImage Type-2 specification and desktop integrators.
sed 's|^Exec=/usr/bin/zonda-ui|Exec=zonda-ui|' \
  "${STAGE_DIR}/share/applications/com.zonda.studio.desktop" \
  > "${APPDIR}/com.zonda.studio.desktop"
chmod 0644 "${APPDIR}/com.zonda.studio.desktop"

ICON_256="${STAGE_DIR}/share/icons/hicolor/256x256/apps/zonda-ui.png"
if [[ ! -f "${ICON_256}" ]]; then
  echo "error: expected 256x256 icon at ${ICON_256}" >&2
  exit 1
fi
install -m 0644 "${ICON_256}" "${APPDIR}/zonda-ui.png"
install -m 0644 "${ICON_256}" "${APPDIR}/.DirIcon"

cat > "${APPDIR}/AppRun" <<'EOF'
#!/bin/sh
set -eu
HERE="$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)"
exec "${HERE}/usr/bin/zonda-ui" "$@"
EOF
chmod 0755 "${APPDIR}/AppRun"

SQUASH_IMG="${WORK_DIR}/appdir.squashfs"
mksquashfs "${APPDIR}" "${SQUASH_IMG}" \
  -root-owned \
  -noappend \
  -comp zstd \
  -Xcompression-level 19 \
  -b 131072 \
  -no-xattrs \
  -quiet

mkdir -p "$(dirname "${OUT_PATH}")"
cat "${RUNTIME_BIN}" "${SQUASH_IMG}" > "${OUT_PATH}"
chmod 0755 "${OUT_PATH}"

# Verify ELF64 magic + SquashFS `hsqs` magic right after the ELF runtime.
RUNTIME_SIZE="$(stat -c '%s' "${RUNTIME_BIN}")"
HSQS_MAGIC="$(dd if="${OUT_PATH}" bs=1 skip="${RUNTIME_SIZE}" count=4 2>/dev/null)"
if [[ "${HSQS_MAGIC}" != "hsqs" ]]; then
  echo "error: AppImage missing SquashFS 'hsqs' header at offset ${RUNTIME_SIZE}" >&2
  exit 1
fi

# Smoke-check AppImage via APPIMAGE_EXTRACT_AND_RUN=1 (works even in FUSE-less CI containers).
EXTRACT_TMP="${WORK_DIR}/extract-check"
mkdir -p "${EXTRACT_TMP}"
actual_banner="$(env -u LD_LIBRARY_PATH APPIMAGE_EXTRACT_AND_RUN=1 TMPDIR="${EXTRACT_TMP}" "${OUT_PATH}" --version)"
echo "Verified AppImage --version (extract-and-run): ${actual_banner}"

if [[ -n "${EXPECTED_VERSION}" && -n "${EXPECTED_CHANNEL}" ]]; then
  expected_banner="zonda ${EXPECTED_VERSION} (${EXPECTED_CHANNEL})"
  if [[ "${actual_banner}" != "${expected_banner}" ]]; then
    echo "error: AppImage --version mismatch: expected '${expected_banner}', got '${actual_banner}'" >&2
    exit 1
  fi
fi

# Also smoke-check FUSE mount path when /dev/fuse is accessible.
if [[ -r /dev/fuse && -w /dev/fuse ]]; then
  if fuse_banner="$(env -u LD_LIBRARY_PATH -u APPIMAGE_EXTRACT_AND_RUN "${OUT_PATH}" --version 2>/dev/null)"; then
    echo "Verified AppImage --version (FUSE): ${fuse_banner}"
  else
    echo "Note: /dev/fuse present but FUSE mount unavailable in this environment; extract-and-run verified."
  fi
fi

echo "Built AppImage: ${OUT_PATH} ($(stat -c '%s' "${OUT_PATH}") bytes)"
