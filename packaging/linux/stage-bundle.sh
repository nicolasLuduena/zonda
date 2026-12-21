#!/usr/bin/env bash
# Stage a self-contained Linux x64 Zonda bundle directory ready for:
#   - `zonda-pack pack-dir <stage> zonda-<ver>-linux-x64.tar.zst` (`linux-x64-zst`)
#   - `packaging/linux/build-appimage.sh` (`linux-x64-appimage`)
#
# Layout produced inside <stage-dir>:
#   bin/zonda-ui              (GUI shell; DT_RPATH=$ORIGIN/../lib)
#   bin/zondad                (local control-plane daemon; DT_RPATH=$ORIGIN/../lib)
#   bin/zonda                 (CLI; DT_RPATH=$ORIGIN/../lib)
#   lib/lib{av,sw}*.so.<ver>  (dereferenced FFmpeg 9.x SONAME shared libraries, zero symlinks)
#   share/applications/com.zonda.studio.desktop
#   share/icons/hicolor/<size>x<size>/apps/zonda-ui.png
#   share/doc/zonda-ui/LICENSE-FFMPEG.txt (when present in FFmpeg SDK)
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"

TARGET_DIR="${REPO_ROOT}/target/release"
STAGE_DIR="${REPO_ROOT}/dist/zonda-linux-x64"
FFMPEG_LIB_DIR="${FFMPEG_DIR:+${FFMPEG_DIR}/lib}"
FFMPEG_LICENSE="${FFMPEG_DIR:+${FFMPEG_DIR}/LICENSE.txt}"
EXPECTED_VERSION=""
EXPECTED_CHANNEL=""

usage() {
  cat <<'EOF'
Usage: stage-bundle.sh [options]
  --target-dir <dir>        Cargo profile output dir containing zonda-ui, zondad, zonda
  --stage-dir <dir>         Destination staging directory (recreated cleanly)
  --ffmpeg-lib-dir <dir>    Directory containing FFmpeg 9.x shared libraries (lib*.so*)
  --ffmpeg-license <file>   Optional FFmpeg LICENSE.txt path to bundle
  --expected-version <ver>  Expected version for --version banner smoke check
  --expected-channel <ch>   Expected channel (stable|beta|dev|local) for smoke check
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --target-dir) TARGET_DIR="$2"; shift 2 ;;
    --stage-dir) STAGE_DIR="$2"; shift 2 ;;
    --ffmpeg-lib-dir) FFMPEG_LIB_DIR="$2"; shift 2 ;;
    --ffmpeg-license) FFMPEG_LICENSE="$2"; shift 2 ;;
    --expected-version) EXPECTED_VERSION="$2"; shift 2 ;;
    --expected-channel) EXPECTED_CHANNEL="$2"; shift 2 ;;
    -h|--help) usage; exit 0 ;;
    *) echo "error: unknown argument: $1" >&2; usage >&2; exit 2 ;;
  esac
done

for bin in zonda-ui zondad zonda; do
  if [[ ! -x "${TARGET_DIR}/${bin}" ]]; then
    echo "error: expected executable ${TARGET_DIR}/${bin}" >&2
    exit 1
  fi
done

if [[ -z "${FFMPEG_LIB_DIR}" || ! -d "${FFMPEG_LIB_DIR}" ]]; then
  if command -v pkg-config >/dev/null 2>&1 && pkg-config --exists libavcodec; then
    FFMPEG_LIB_DIR="$(pkg-config --variable=libdir libavcodec)"
  fi
fi

if [[ -z "${FFMPEG_LIB_DIR}" || ! -d "${FFMPEG_LIB_DIR}" ]]; then
  echo "error: could not locate FFmpeg shared library directory (pass --ffmpeg-lib-dir or set FFMPEG_DIR)" >&2
  exit 1
fi

rm -rf "${STAGE_DIR}"
mkdir -p "${STAGE_DIR}/bin" "${STAGE_DIR}/lib" "${STAGE_DIR}/share/applications" "${STAGE_DIR}/share/doc/zonda-ui"

# 1. Stage binaries and verify embedded $ORIGIN/../lib search path.
for bin in zonda-ui zondad zonda; do
  install -m 0755 "${TARGET_DIR}/${bin}" "${STAGE_DIR}/bin/${bin}"
  rpath_info="$(readelf -d "${STAGE_DIR}/bin/${bin}" | grep -E '\((RPATH|RUNPATH)\)' || true)"
  if [[ "${rpath_info}" != *'$ORIGIN/../lib'* ]]; then
    echo "error: ${bin} is missing \$ORIGIN/../lib RPATH/RUNPATH (got: ${rpath_info:-<none>})" >&2
    echo "hint: build with RUSTFLAGS=\"-C link-arg=-Wl,--disable-new-dtags -C link-arg=-Wl,-rpath,\\\$ORIGIN/../lib\"" >&2
    exit 1
  fi
done

# 2. Copy all FFmpeg 9.x shared libraries by dereferenced SONAME (zero symlinks for deterministic zonda-pack).
shopt -s nullglob
copied_libs=0
declare -A seen_sonames=()
for lib_prefix in libavcodec libavdevice libavfilter libavformat libavutil libswresample libswscale libpostproc; do
  for candidate in "${FFMPEG_LIB_DIR}/${lib_prefix}.so" "${FFMPEG_LIB_DIR}/${lib_prefix}.so."*; do
    [[ -e "${candidate}" ]] || continue
    # Skip linker scripts or non-ELF files.
    head -c 4 "${candidate}" 2>/dev/null | grep -q $'\x7fELF' || continue
    soname="$(readelf -d "${candidate}" 2>/dev/null | sed -n 's/.*(SONAME).*Library soname: \[\(.*\)\]/\1/p' | head -n 1)"
    if [[ -z "${soname}" ]]; then
      continue
    fi
    if [[ -n "${seen_sonames[${soname}]:-}" ]]; then
      continue
    fi
    seen_sonames["${soname}"]=1
    cp -L "${candidate}" "${STAGE_DIR}/lib/${soname}"
    chmod 0644 "${STAGE_DIR}/lib/${soname}"
    copied_libs=$((copied_libs + 1))
  done
done

if [[ "${copied_libs}" -lt 6 ]]; then
  echo "error: expected at least 6 FFmpeg shared libraries in ${FFMPEG_LIB_DIR}, copied ${copied_libs}" >&2
  exit 1
fi

# 3. Stage FreeDesktop desktop entry, hicolor icons, and FFmpeg license.
install -m 0644 "${REPO_ROOT}/packaging/linux/com.zonda.studio.desktop" \
  "${STAGE_DIR}/share/applications/com.zonda.studio.desktop"

for sz in 16 22 24 32 48 64 128 256 512; do
  src_icon="${REPO_ROOT}/packaging/icons/hicolor/${sz}x${sz}/apps/zonda-ui.png"
  if [[ ! -f "${src_icon}" ]]; then
    echo "error: missing app icon ${src_icon}" >&2
    exit 1
  fi
  dst_icon_dir="${STAGE_DIR}/share/icons/hicolor/${sz}x${sz}/apps"
  mkdir -p "${dst_icon_dir}"
  install -m 0644 "${src_icon}" "${dst_icon_dir}/zonda-ui.png"
done

if [[ -n "${FFMPEG_LICENSE}" && -f "${FFMPEG_LICENSE}" ]]; then
  install -m 0644 "${FFMPEG_LICENSE}" "${STAGE_DIR}/share/doc/zonda-ui/LICENSE-FFMPEG.txt"
fi

# 4. Verify self-contained FFmpeg dynamic linking with LD_LIBRARY_PATH unset.
stage_lib_real="$(realpath "${STAGE_DIR}/lib")"
for bin in zonda-ui zondad zonda; do
  ldd_out="$(env -u LD_LIBRARY_PATH ldd "${STAGE_DIR}/bin/${bin}")"
  if echo "${ldd_out}" | grep -Fq "not found"; then
    echo "error: unresolved shared library in staged ${bin}:" >&2
    echo "${ldd_out}" >&2
    exit 1
  fi
  while IFS= read -r line; do
    resolved="$(echo "${line}" | awk '{print $3}')"
    resolved_real=""
    if [[ -n "${resolved}" && -e "${resolved}" ]]; then
      resolved_real="$(realpath "${resolved}")"
    fi
    if [[ -z "${resolved_real}" || "${resolved_real}" != "${stage_lib_real}/"* ]]; then
      echo "error: ${bin} resolved FFmpeg lib outside staged lib dir: ${line}" >&2
      echo "expected prefix: ${stage_lib_real}/" >&2
      exit 1
    fi
  done < <(echo "${ldd_out}" | grep -E 'lib(avcodec|avdevice|avfilter|avformat|avutil|swresample|swscale)\.so' || true)
done

# 5. Smoke-check --version banners cleanly without LD_LIBRARY_PATH.
actual_ui_banner="$(env -u LD_LIBRARY_PATH "${STAGE_DIR}/bin/zonda-ui" --version)"
echo "Verified staged bin/zonda-ui banner: ${actual_ui_banner}"
if [[ -n "${EXPECTED_VERSION}" && -n "${EXPECTED_CHANNEL}" ]]; then
  expected_banner="zonda ${EXPECTED_VERSION} (${EXPECTED_CHANNEL})"
  if [[ "${actual_ui_banner}" != "${expected_banner}" ]]; then
    echo "error: zonda-ui --version mismatch: expected '${expected_banner}', got '${actual_ui_banner}'" >&2
    exit 1
  fi
fi

actual_daemon_banner="$(env -u LD_LIBRARY_PATH "${STAGE_DIR}/bin/zondad" --version)"
echo "Verified staged bin/zondad banner: ${actual_daemon_banner}"
actual_cli_banner="$(env -u LD_LIBRARY_PATH "${STAGE_DIR}/bin/zonda" --version)"
echo "Verified staged bin/zonda banner: ${actual_cli_banner}"

echo "Staged Linux x64 bundle at ${STAGE_DIR} (${copied_libs} FFmpeg shared libs)"
