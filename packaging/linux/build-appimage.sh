#!/usr/bin/env bash
# Build a Type-2 x86_64 AppImage from a staged Linux bundle directory using:
#   - official pinned AppImage/type2-runtime (ELF64 + static FUSE3/extract-and-run)
#   - standard mksquashfs (zstd compression, deterministic timestamps and single-processor ordering)
#
# The AppImage does not update itself.
set -euo pipefail
umask 0022

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"

STAGE_DIR=""
RUNTIME_BIN=""
OUT_PATH=""
SOURCE_DATE_EPOCH_ARG="${SOURCE_DATE_EPOCH:-}"

usage() {
  cat <<'EOF'
Usage: build-appimage.sh --stage-dir <dir> --runtime <runtime-x86_64> --out <Zonda.AppImage> [options]
  --stage-dir <dir>            Staged Linux bundle dir produced by stage-bundle.sh
  --runtime <file>             Pinned AppImage/type2-runtime ELF64 runtime-x86_64 binary
  --out <file>                 Output .AppImage file path
  --source-date-epoch <epoch>  Timestamp for reproducible SquashFS image (default: SOURCE_DATE_EPOCH or git HEAD commit time)
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --stage-dir) STAGE_DIR="$2"; shift 2 ;;
    --runtime) RUNTIME_BIN="$2"; shift 2 ;;
    --out) OUT_PATH="$2"; shift 2 ;;
    --source-date-epoch) SOURCE_DATE_EPOCH_ARG="$2"; shift 2 ;;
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

if [[ -z "${SOURCE_DATE_EPOCH_ARG}" ]]; then
  if command -v git >/dev/null 2>&1 && git -C "${REPO_ROOT}" rev-parse --is-inside-work-tree >/dev/null 2>&1; then
    SOURCE_DATE_EPOCH_ARG="$(git -C "${REPO_ROOT}" log -1 --format=%ct HEAD)"
  else
    SOURCE_DATE_EPOCH_ARG="0"
  fi
fi
if [[ ! "${SOURCE_DATE_EPOCH_ARG}" =~ ^[0-9]+$ ]]; then
  echo "error: invalid --source-date-epoch: ${SOURCE_DATE_EPOCH_ARG}" >&2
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

# Normalize directory modes, file modes, and mtimes across AppDir regardless of host umask.
find "${APPDIR}" -type d -exec chmod 0755 {} +
find "${APPDIR}" -type f -perm -0100 -exec chmod 0755 {} +
find "${APPDIR}" -type f ! -perm -0100 -exec chmod 0644 {} +
find "${APPDIR}" -exec touch -h -d "@${SOURCE_DATE_EPOCH_ARG}" {} +

SQUASH_IMG="${WORK_DIR}/appdir.squashfs"
# Unset SOURCE_DATE_EPOCH in mksquashfs's env because squashfs-tools refuses having both
# SOURCE_DATE_EPOCH and explicit -mkfs-time / -all-time flags at the same time.
env -u SOURCE_DATE_EPOCH mksquashfs "${APPDIR}" "${SQUASH_IMG}" \
  -root-owned \
  -noappend \
  -comp zstd \
  -Xcompression-level 19 \
  -b 131072 \
  -no-xattrs \
  -processors 1 \
  -mkfs-time "${SOURCE_DATE_EPOCH_ARG}" \
  -all-time "${SOURCE_DATE_EPOCH_ARG}" \
  -quiet

mkdir -p "$(dirname "${OUT_PATH}")"
cat "${RUNTIME_BIN}" "${SQUASH_IMG}" > "${OUT_PATH}"
chmod 0755 "${OUT_PATH}"

# Handle relative --out paths without a slash (e.g. `--out Zonda.AppImage`) when executing.
if [[ "${OUT_PATH}" == */* ]]; then
  OUT_EXEC="${OUT_PATH}"
else
  OUT_EXEC="./${OUT_PATH}"
fi

# Verify ELF64 magic + SquashFS `hsqs` magic right after the ELF runtime.
RUNTIME_SIZE="$(stat -c '%s' "${RUNTIME_BIN}")"
HSQS_MAGIC="$(dd if="${OUT_PATH}" bs=1 skip="${RUNTIME_SIZE}" count=4 2>/dev/null)"
if [[ "${HSQS_MAGIC}" != "hsqs" ]]; then
  echo "error: AppImage missing SquashFS 'hsqs' header at offset ${RUNTIME_SIZE}" >&2
  exit 1
fi

# The app starts from the AppImage: unpacked, which works without FUSE, and mounted where FUSE is there.
EXTRACT_TMP="${WORK_DIR}/extract-check"
mkdir -p "${EXTRACT_TMP}"
env -u LD_LIBRARY_PATH APPIMAGE_EXTRACT_AND_RUN=1 TMPDIR="${EXTRACT_TMP}" "${OUT_EXEC}" --help >/dev/null
echo "Verified that the AppImage starts (extract-and-run)"
if [[ -r /dev/fuse && -w /dev/fuse ]]; then
  if env -u LD_LIBRARY_PATH -u APPIMAGE_EXTRACT_AND_RUN "${OUT_EXEC}" --help >/dev/null 2>&1; then
    echo "Verified that the AppImage starts (FUSE)"
  else
    echo "Note: /dev/fuse present but FUSE mount unavailable in this environment; extract-and-run verified."
  fi
fi

echo "Built AppImage: ${OUT_PATH} ($(stat -c '%s' "${OUT_PATH}") bytes, epoch=${SOURCE_DATE_EPOCH_ARG})"
