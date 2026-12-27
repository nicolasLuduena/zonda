#!/usr/bin/env bash
# Build and cache LGPLv2.1+-only FFmpeg 9.0.2 (shared dylibs) for macOS arm64.
#
# Per docs/adr/0006-ffmpeg-release-licensing.md, official Zonda releases dynamically link
# LGPL-only FFmpeg compiled without --enable-gpl, without --enable-nonfree, and without
# GPL codecs (libx264/libx265). Hardware H.264 uses VideoToolbox with BSD-2-Clause
# libopenh264 as software fallback.
set -euo pipefail

FFMPEG_VERSION="9.0.2"
FFMPEG_URL="https://ffmpeg.org/releases/ffmpeg-${FFMPEG_VERSION}.tar.xz"
FFMPEG_SHA256="8c3850283eb25fa026482078a04051e0be17347b09ef81a0849bec15a96e002e"

# Permissive / LGPL-only Homebrew codec dependencies (zero GPL x264/x265).
BREW_RUNTIME_DEPS=(openh264 libvpx aom libvorbis opus lame webp)
BREW_BUILD_DEPS=(nasm pkg-config)

CACHE_DIR="${ZONDA_BLOOD_CACHE:-$HOME/.cache/zonda}"
PREFIX=""
INSTALL_DEPS=0
GITHUB_ENV_OUT=0

usage() {
  cat <<'EOF'
Usage: build-macos-ffmpeg.sh [options]
  --prefix <dir>    Install prefix (default: ${ZONDA_BLOOD_CACHE:-~/.cache/zonda}/ffmpeg-macos-9.0.2-lgpl)
  --install-deps    Install permissive/LGPL Homebrew codec deps before building/verifying
  --github-env      Write ZONDA_FFMPEG_*, CPATH, LIBRARY_PATH, PKG_CONFIG_PATH, DYLD_LIBRARY_PATH
                    to $GITHUB_ENV and prepend <prefix>/bin to $GITHUB_PATH
EOF
}

die() { echo "build-macos-ffmpeg: $*" >&2; exit 1; }

while [[ $# -gt 0 ]]; do
  case "$1" in
    --prefix) PREFIX="$2"; shift 2 ;;
    --install-deps) INSTALL_DEPS=1; shift ;;
    --github-env) GITHUB_ENV_OUT=1; shift ;;
    -h|--help) usage; exit 0 ;;
    *) die "unknown argument: $1" ;;
  esac
done

if [[ -z "${PREFIX}" ]]; then
  PREFIX="${CACHE_DIR}/ffmpeg-macos-${FFMPEG_VERSION}-lgpl"
fi

BREW_PREFIX="$(brew --prefix 2>/dev/null || echo /opt/homebrew)"
export PATH="${BREW_PREFIX}/bin:${PATH}"
export PKG_CONFIG_PATH="${BREW_PREFIX}/lib/pkgconfig:${BREW_PREFIX}/share/pkgconfig${PKG_CONFIG_PATH:+:${PKG_CONFIG_PATH}}"

# Configure flags (bump CONFIG_STAMP whenever these flags change to invalidate stale caches).
CONFIGURE_FLAGS=(
  "--prefix=${PREFIX}"
  "--cc=/usr/bin/clang"
  "--enable-shared"
  "--disable-static"
  "--disable-doc"
  "--disable-debug"
  "--disable-ffplay"
  "--disable-autodetect"
  "--enable-zlib"
  "--enable-videotoolbox"
  "--enable-audiotoolbox"
  "--enable-libopenh264"
  "--enable-libvpx"
  "--enable-libaom"
  "--enable-libvorbis"
  "--enable-libopus"
  "--enable-libmp3lame"
  "--enable-libwebp"
  "--extra-cflags=-I${BREW_PREFIX}/include"
  "--extra-ldflags=-L${BREW_PREFIX}/lib"
)
CONFIG_STAMP="${FFMPEG_VERSION}:${FFMPEG_SHA256}:lgplv2.1-v1:${PREFIX}"

verify_checksum() {
  local expected="$1"
  local file="$2"
  if command -v shasum >/dev/null 2>&1; then
    printf '%s  %s\n' "${expected}" "${file}" | shasum -a 256 -c - >/dev/null
  else
    printf '%s  %s\n' "${expected}" "${file}" | sha256sum --check >/dev/null
  fi
}

need_build=1
if [[ -x "${PREFIX}/bin/ffmpeg" && -f "${PREFIX}/LICENSE.txt" && -f "${PREFIX}/.stamp" ]]; then
  if [[ "$(cat "${PREFIX}/.stamp")" == "${CONFIG_STAMP}" ]] \
    && find "${PREFIX}/lib" -maxdepth 1 -name 'libavcodec.*.dylib' | grep -q .; then
    need_build=0
  fi
fi

if [[ "${INSTALL_DEPS}" -eq 1 ]]; then
  command -v brew >/dev/null || die "brew not found (required for --install-deps)"
  wanted=("${BREW_RUNTIME_DEPS[@]}")
  if [[ "${need_build}" -eq 1 ]]; then
    wanted+=("${BREW_BUILD_DEPS[@]}")
  fi
  missing=()
  for dep in "${wanted[@]}"; do
    if ! brew list --formula "${dep}" >/dev/null 2>&1; then
      missing+=("${dep}")
    fi
  done
  if [[ ${#missing[@]} -gt 0 ]]; then
    HOMEBREW_NO_AUTO_UPDATE=1 HOMEBREW_NO_INSTALLED_DEPENDENTS_CHECK=1 \
      brew install "${missing[@]}"
  fi
fi

if [[ "${need_build}" -eq 1 ]]; then
  WORK_DIR="$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/zonda-ffmpeg-macos.XXXXXX")"
  trap 'rm -rf "${WORK_DIR}"' EXIT

  mkdir -p "$(dirname "${PREFIX}")"
  echo "build-macos-ffmpeg: downloading FFmpeg ${FFMPEG_VERSION} (${FFMPEG_URL})" >&2
  curl -fsSL --retry 3 -o "${WORK_DIR}/src.tar.xz" "${FFMPEG_URL}"
  verify_checksum "${FFMPEG_SHA256}" "${WORK_DIR}/src.tar.xz"

  mkdir -p "${WORK_DIR}/src"
  tar -xf "${WORK_DIR}/src.tar.xz" -C "${WORK_DIR}/src" --strip-components=1

  STAGE_PREFIX="${PREFIX}.new.$$"
  rm -rf "${STAGE_PREFIX}"

  (
    cd "${WORK_DIR}/src"
    ./configure "${CONFIGURE_FLAGS[@]}" || {
      tail -n 40 ffbuild/config.log >&2 || true
      exit 1
    }
    JOBS="$(sysctl -n hw.ncpu 2>/dev/null || nproc 2>/dev/null || echo 4)"
    make -s -j"${JOBS}"
    make -s install DESTDIR="${WORK_DIR}/dest"
  )

  # Move staged prefix atomically into place.
  STAGED_TREE="${WORK_DIR}/dest${PREFIX}"
  [[ -d "${STAGED_TREE}" ]] || die "expected installed tree at ${STAGED_TREE}"
  cp -f "${WORK_DIR}/src/COPYING.LGPLv2.1" "${STAGED_TREE}/LICENSE.txt"
  chmod 0644 "${STAGED_TREE}/LICENSE.txt"
  printf '%s\n' "${CONFIG_STAMP}" > "${STAGED_TREE}/.stamp"

  mv "${STAGED_TREE}" "${STAGE_PREFIX}"
  rm -rf "${PREFIX}"
  mv "${STAGE_PREFIX}" "${PREFIX}"
fi

# Verify LGPL-only build configuration, required encoders, and license text.
FFMPEG_BIN="${PREFIX}/bin/ffmpeg"
[[ -x "${FFMPEG_BIN}" ]] || die "missing ${FFMPEG_BIN}"
[[ -f "${PREFIX}/LICENSE.txt" ]] || die "missing ${PREFIX}/LICENSE.txt"

"${FFMPEG_BIN}" -hide_banner -version | head -n 2 >&2
if "${FFMPEG_BIN}" -hide_banner -buildconf | grep -qE -- '--enable-gpl|--enable-nonfree'; then
  die "FFmpeg was built with --enable-gpl or --enable-nonfree (violates ADR-0006)"
fi
"${FFMPEG_BIN}" -hide_banner -encoders | grep -q 'libopenh264' \
  || die "FFmpeg build is missing libopenh264 encoder"
"${FFMPEG_BIN}" -hide_banner -encoders | grep -q 'h264_videotoolbox' \
  || die "FFmpeg build is missing h264_videotoolbox encoder"
grep -qi 'GNU LESSER GENERAL PUBLIC LICENSE' "${PREFIX}/LICENSE.txt" \
  || die "${PREFIX}/LICENSE.txt does not contain LGPL license text"

join_colon() {
  local first="$1"
  local existing="${2:-}"
  if [[ -n "${existing}" ]]; then
    printf '%s:%s' "${first}" "${existing}"
  else
    printf '%s' "${first}"
  fi
}

NEW_CPATH="$(join_colon "${PREFIX}/include" "${CPATH:-}")"
NEW_LIBRARY_PATH="$(join_colon "${PREFIX}/lib" "${LIBRARY_PATH:-}")"
NEW_PKG_CONFIG_PATH="$(join_colon "${PREFIX}/lib/pkgconfig" "${PKG_CONFIG_PATH:-}")"
NEW_DYLD_LIBRARY_PATH="$(join_colon "${PREFIX}/lib" "${DYLD_LIBRARY_PATH:-}")"

if [[ "${GITHUB_ENV_OUT}" -eq 1 ]]; then
  [[ -n "${GITHUB_ENV:-}" ]] || die "--github-env requested but GITHUB_ENV is unset"
  {
    echo "ZONDA_FFMPEG_DIR=${PREFIX}"
    echo "ZONDA_FFMPEG_LIB=${PREFIX}/lib"
    echo "ZONDA_FFMPEG_LICENSE=${PREFIX}/LICENSE.txt"
    echo "CPATH=${NEW_CPATH}"
    echo "LIBRARY_PATH=${NEW_LIBRARY_PATH}"
    echo "PKG_CONFIG_PATH=${NEW_PKG_CONFIG_PATH}"
    echo "DYLD_LIBRARY_PATH=${NEW_DYLD_LIBRARY_PATH}"
  } >> "${GITHUB_ENV}"
  if [[ -n "${GITHUB_PATH:-}" ]]; then
    echo "${PREFIX}/bin" >> "${GITHUB_PATH}"
  fi
  echo "build-macos-ffmpeg: exported LGPL FFmpeg ${FFMPEG_VERSION} env vars to ${GITHUB_ENV}" >&2
else
  cat <<EOF
ZONDA_FFMPEG_DIR=${PREFIX}
ZONDA_FFMPEG_LIB=${PREFIX}/lib
ZONDA_FFMPEG_LICENSE=${PREFIX}/LICENSE.txt
CPATH=${NEW_CPATH}
LIBRARY_PATH=${NEW_LIBRARY_PATH}
PKG_CONFIG_PATH=${NEW_PKG_CONFIG_PATH}
DYLD_LIBRARY_PATH=${NEW_DYLD_LIBRARY_PATH}
EOF
fi
