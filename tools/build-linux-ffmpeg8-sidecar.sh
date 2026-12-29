#!/usr/bin/env bash
# Build and package a reproducible LGPLv2.1+-only FFmpeg 8.1.4 shared-library sidecar
# tarball for Linux x86_64 Zonda-managed Bloodshot installs (#512).
#
# Per docs/adr/0006-ffmpeg-release-licensing.md and docs/blood/adr/0009-linux-bundles.md,
# this build strictly excludes --enable-gpl, --enable-nonfree, --enable-version3, libx264,
# and libx265, and dynamically links BSD-2-Clause libopenh264 for software H.264 encoding.
#
# Produced archive (flat regular files, zero symlinks):
#   libavutil.so.60
#   libavcodec.so.62
#   libavformat.so.62
#   libswscale.so.9
#   libswresample.so.6
#   libopenh264.so.<N>   (bundled from build host so runtime works without host libopenh264)
#   LICENSE.LGPLv2.1
#   LICENSE.OpenH264
#   FFMPEG-BUILD-INFO.txt
set -euo pipefail
umask 0022

FFMPEG_VERSION="8.1.4"
FFMPEG_URL="https://ffmpeg.org/releases/ffmpeg-${FFMPEG_VERSION}.tar.xz"
FFMPEG_SHA256="8155bdaf6640bfcec206d543a152832d1737a225eb64edf7d9e4f912f0f04bac"
ARCHIVE_NAME="zonda-bloodshot-ffmpeg8-${FFMPEG_VERSION}-linux-x64-lgpl.tar.gz"

OUT_DIR="out/bloodshot-ffmpeg8-runtime"
SOURCE_DATE_EPOCH_ARG="${SOURCE_DATE_EPOCH:-}"
JOBS="$(nproc 2>/dev/null || echo 4)"

usage() {
  cat <<'EOF'
Usage: build-linux-ffmpeg8-sidecar.sh [options]
  --out-dir <dir>              Output directory for .tar.gz and .sha256 (default: out/bloodshot-ffmpeg8-runtime)
  --source-date-epoch <epoch>  Reproducible archive mtime (default: SOURCE_DATE_EPOCH or git HEAD time or 0)
  --jobs <n>                   Parallel make jobs (default: nproc)
EOF
}

die() { echo "build-linux-ffmpeg8-sidecar: $*" >&2; exit 1; }

while [[ $# -gt 0 ]]; do
  case "$1" in
    --out-dir) OUT_DIR="$2"; shift 2 ;;
    --source-date-epoch) SOURCE_DATE_EPOCH_ARG="$2"; shift 2 ;;
    --jobs) JOBS="$2"; shift 2 ;;
    -h|--help) usage; exit 0 ;;
    *) die "unknown argument: $1" ;;
  esac
done

[[ "$(uname -s)" == "Linux" ]] || die "this script only builds Linux x86_64 sidecars"
[[ "$(uname -m)" == "x86_64" ]] || die "expected x86_64 host, got $(uname -m)"
[[ "${JOBS}" =~ ^[1-9][0-9]*$ ]] || die "invalid --jobs: ${JOBS}"

for tool in curl sha256sum tar gzip make gcc nasm pkg-config patchelf readelf ldd; do
  command -v "${tool}" >/dev/null 2>&1 || die "required tool not found: ${tool}"
done

if [[ -z "${SOURCE_DATE_EPOCH_ARG}" ]]; then
  if command -v git >/dev/null 2>&1 && git rev-parse --is-inside-work-tree >/dev/null 2>&1; then
    SOURCE_DATE_EPOCH_ARG="$(git log -1 --format=%ct HEAD)"
  else
    SOURCE_DATE_EPOCH_ARG="0"
  fi
fi
[[ "${SOURCE_DATE_EPOCH_ARG}" =~ ^[0-9]+$ ]] || die "invalid --source-date-epoch: ${SOURCE_DATE_EPOCH_ARG}"

WORK_DIR="$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/zonda-ffmpeg8-sidecar.XXXXXX")"
trap 'rm -rf "${WORK_DIR}"' EXIT

INSTALL_PREFIX="/opt/zonda-ffmpeg8-sidecar"
STAGE_DIR="${WORK_DIR}/stage"
mkdir -p "${OUT_DIR}" "${WORK_DIR}/src" "${STAGE_DIR}"

echo "build-linux-ffmpeg8-sidecar: downloading FFmpeg ${FFMPEG_VERSION} (${FFMPEG_URL})" >&2
curl -fsSL --retry 3 -o "${WORK_DIR}/src.tar.xz" "${FFMPEG_URL}"
printf '%s  %s\n' "${FFMPEG_SHA256}" "${WORK_DIR}/src.tar.xz" | sha256sum --check >/dev/null
tar -xf "${WORK_DIR}/src.tar.xz" -C "${WORK_DIR}/src" --strip-components=1

# Strictly LGPLv2.1+ configure flags: zero --enable-gpl, zero --enable-nonfree, zero --enable-version3.
CONFIGURE_FLAGS=(
  "--prefix=${INSTALL_PREFIX}"
  "--enable-shared"
  "--disable-static"
  "--disable-doc"
  "--disable-debug"
  "--disable-ffplay"
  "--disable-ffprobe"
  "--disable-autodetect"
  "--disable-avdevice"
  "--disable-avfilter"
  "--enable-zlib"
  "--enable-libopenh264"
)

(
  cd "${WORK_DIR}/src"
  ./configure "${CONFIGURE_FLAGS[@]}" || {
    tail -n 40 ffbuild/config.log >&2 || true
    exit 1
  }
  make -s -j"${JOBS}"
  make -s install DESTDIR="${WORK_DIR}/dest"
)

INSTALLED="${WORK_DIR}/dest${INSTALL_PREFIX}"
FFMPEG_BIN="${INSTALLED}/bin/ffmpeg"
[[ -x "${FFMPEG_BIN}" ]] || die "missing built ffmpeg binary at ${FFMPEG_BIN}"

# Verify LGPL-only configuration (no GPL / no nonfree) and OpenH264 encoder availability.
BUILD_CONF="$(LD_LIBRARY_PATH="${INSTALLED}/lib" "${FFMPEG_BIN}" -hide_banner -buildconf)"
LD_LIBRARY_PATH="${INSTALLED}/lib" "${FFMPEG_BIN}" -hide_banner -version | head -n 2 >&2
if printf '%s\n' "${BUILD_CONF}" | grep -qE -- '--enable-gpl|--enable-nonfree'; then
  die "FFmpeg was built with --enable-gpl or --enable-nonfree (violates ADR-0006)"
fi
LD_LIBRARY_PATH="${INSTALLED}/lib" "${FFMPEG_BIN}" -hide_banner -encoders | grep -q 'libopenh264' \
  || die "FFmpeg build is missing libopenh264 encoder"

# Stage exact FFmpeg 8 SONAME regular files (no symlinks) with DT_RPATH=$ORIGIN.
EXPECTED_SONAMES=(
  "libavutil.so.60"
  "libavcodec.so.62"
  "libavformat.so.62"
  "libswscale.so.9"
  "libswresample.so.6"
)

for soname in "${EXPECTED_SONAMES[@]}"; do
  src_lib="${INSTALLED}/lib/${soname}"
  [[ -e "${src_lib}" ]] || die "expected FFmpeg 8 SONAME missing: ${soname}"
  real_lib="$(realpath "${src_lib}")"
  install -m 0644 "${real_lib}" "${STAGE_DIR}/${soname}"
  actual_soname="$(readelf -d "${STAGE_DIR}/${soname}" | sed -n 's/.*(SONAME).*\[\(.*\)\]/\1/p')"
  [[ "${actual_soname}" == "${soname}" ]] \
    || die "SONAME mismatch for ${soname}: readelf reported '${actual_soname}'"
  patchelf --force-rpath --set-rpath '$ORIGIN' "${STAGE_DIR}/${soname}"
done

# Fail-closed OpenH264 staging: if libavcodec.so.62 DT_NEEDED references libopenh264, we MUST
# bundle both libopenh264.so.<N> and Cisco's BSD-2-Clause license/copyright notice.
OPENH264_NEEDED="$(readelf -d "${STAGE_DIR}/libavcodec.so.62" | sed -n 's/.*(NEEDED).*\[\(libopenh264\.so\.[^]]*\)\]/\1/p')"
OPENH264_PKG_VERSION="none"
if [[ -n "${OPENH264_NEEDED}" ]]; then
  OPENH264_LINE="$(LD_LIBRARY_PATH="${STAGE_DIR}" ldd "${STAGE_DIR}/libavcodec.so.62" | awk '$1 ~ /^libopenh264\.so\.[0-9]+$/ && $2 == "=>" && $3 != "not" {print $1, $3}')"
  [[ -n "${OPENH264_LINE}" ]] \
    || die "libavcodec.so.62 requires ${OPENH264_NEEDED} via DT_NEEDED, but ldd could not resolve it"
  read -r openh264_soname openh264_path <<< "${OPENH264_LINE}"
  [[ "${openh264_soname}" == "${OPENH264_NEEDED}" ]] \
    || die "libopenh264 SONAME mismatch: DT_NEEDED=${OPENH264_NEEDED}, ldd=${openh264_soname}"
  [[ "${openh264_soname}" =~ ^libopenh264\.so\.[0-9]{1,4}$ ]] \
    || die "unexpected libopenh264 SONAME: ${openh264_soname}"
  install -m 0644 "$(realpath "${openh264_path}")" "${STAGE_DIR}/${openh264_soname}"
  patchelf --force-rpath --set-rpath '$ORIGIN' "${STAGE_DIR}/${openh264_soname}"

  OPENH264_LICENSE_SRC=""
  for cand in \
    /usr/share/doc/libopenh264-dev/copyright \
    /usr/share/doc/libopenh264-*/copyright \
    /usr/share/licenses/openh264/LICENSE \
    /usr/share/licenses/libopenh264/LICENSE; do
    if [[ -f "${cand}" && -s "${cand}" ]]; then
      OPENH264_LICENSE_SRC="${cand}"
      break
    fi
  done
  [[ -n "${OPENH264_LICENSE_SRC}" ]] \
    || die "could not locate BSD-2-Clause license/copyright file for bundled ${openh264_soname}"
  install -m 0644 "${OPENH264_LICENSE_SRC}" "${STAGE_DIR}/LICENSE.OpenH264"
  [[ -s "${STAGE_DIR}/LICENSE.OpenH264" ]] || die "staged LICENSE.OpenH264 is empty"

  if command -v dpkg-query >/dev/null 2>&1; then
    OPENH264_PKG_VERSION="$(dpkg-query -W -f='${Package} ${Version}' libopenh264-dev 2>/dev/null || pkg-config --modversion openh264 2>/dev/null || echo unknown)"
  else
    OPENH264_PKG_VERSION="$(pkg-config --modversion openh264 2>/dev/null || echo unknown)"
  fi
fi

# Reject GPL codecs and audit every staged .so's DT_NEEDED entries against ${STAGE_DIR}
# plus the minimal universal Linux system library allowlist.
if find "${STAGE_DIR}" -maxdepth 1 \( -name 'libx264*' -o -name 'libx265*' \) | grep -q .; then
  die "found forbidden GPL codec library in staged sidecar"
fi

is_allowed_system_needed() {
  case "$1" in
    libc.so.6|libm.so.6|libmvec.so.1|libpthread.so.0|libdl.so.2|librt.so.1|ld-linux-x86-64.so.2|libz.so.1|libstdc++.so.6|libgcc_s.so.1)
      return 0 ;;
    *)
      return 1 ;;
  esac
}

for lib in "${STAGE_DIR}"/*.so.*; do
  if LD_LIBRARY_PATH="${STAGE_DIR}" ldd "${lib}" | grep -q 'not found'; then
    LD_LIBRARY_PATH="${STAGE_DIR}" ldd "${lib}" >&2
    die "unresolved shared library dependency in $(basename "${lib}")"
  fi
  while IFS= read -r needed; do
    [[ -n "${needed}" ]] || continue
    if [[ -f "${STAGE_DIR}/${needed}" ]] || is_allowed_system_needed "${needed}"; then
      continue
    fi
    die "unexpected DT_NEEDED dependency '${needed}' in $(basename "${lib}") (not staged and not in minimal system allowlist)"
  done < <(readelf -d "${lib}" | sed -n 's/.*(NEEDED).*\[\(.*\)\]/\1/p')
done

# Copy exact LGPLv2.1 license text and write build provenance metadata.
install -m 0644 "${WORK_DIR}/src/COPYING.LGPLv2.1" "${STAGE_DIR}/LICENSE.LGPLv2.1"
grep -qi 'GNU LESSER GENERAL PUBLIC LICENSE' "${STAGE_DIR}/LICENSE.LGPLv2.1" \
  || die "LICENSE.LGPLv2.1 does not contain LGPL license text"

{
  echo "Zonda Bloodshot Linux x86_64 LGPL FFmpeg 8 Sidecar Runtime"
  echo "=========================================================="
  echo "FFmpeg version: ${FFMPEG_VERSION}"
  echo "Upstream source: ${FFMPEG_URL}"
  echo "Upstream SHA-256: ${FFMPEG_SHA256}"
  echo "License: GNU Lesser General Public License v2.1+ (see LICENSE.LGPLv2.1)"
  echo "OpenH264: BSD-2-Clause (see LICENSE.OpenH264; package: ${OPENH264_PKG_VERSION})"
  echo "Licensing ADR: docs/adr/0006-ffmpeg-release-licensing.md"
  echo ""
  echo "Packaged files:"
  (cd "${STAGE_DIR}" && LC_ALL=C ls -1)
  echo ""
  echo "Configure flags:"
  printf '  %s\n' "${CONFIGURE_FLAGS[@]}"
  echo ""
  echo "ffmpeg -buildconf:"
  printf '%s\n' "${BUILD_CONF}"
} > "${STAGE_DIR}/FFMPEG-BUILD-INFO.txt"
chmod 0644 "${STAGE_DIR}/FFMPEG-BUILD-INFO.txt"

# Verify zero symlinks and zero subdirectories in staging tree.
if find "${STAGE_DIR}" -mindepth 1 \( -type l -o -type d \) | grep -q .; then
  die "staged sidecar must contain only flat regular files (no symlinks or directories)"
fi

ARCHIVE_PATH="${OUT_DIR}/${ARCHIVE_NAME}"
mapfile -t STAGE_FILES < <(cd "${STAGE_DIR}" && LC_ALL=C ls -1)
(
  cd "${STAGE_DIR}"
  tar \
    --sort=name \
    --mtime="@${SOURCE_DATE_EPOCH_ARG}" \
    --owner=0 \
    --group=0 \
    --numeric-owner \
    -cf - "${STAGE_FILES[@]}" | gzip -n -9
) > "${ARCHIVE_PATH}.tmp"
mv "${ARCHIVE_PATH}.tmp" "${ARCHIVE_PATH}"

(
  cd "${OUT_DIR}"
  sha256sum "${ARCHIVE_NAME}" > "${ARCHIVE_NAME}.sha256"
  sha256sum --check "${ARCHIVE_NAME}.sha256" >/dev/null
)

ARCHIVE_SHA256="$(awk '{print $1}' "${ARCHIVE_PATH}.sha256")"
echo "build-linux-ffmpeg8-sidecar: wrote ${ARCHIVE_PATH}" >&2
echo "build-linux-ffmpeg8-sidecar: sha256=${ARCHIVE_SHA256}" >&2
echo "build-linux-ffmpeg8-sidecar: pin BLOODSHOT_FFMPEG8_RUNTIME_SHA256 in apps/zondad/bloodshot/runtime.blood after publishing" >&2
