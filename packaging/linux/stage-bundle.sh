#!/usr/bin/env bash
# Stage a Linux x64 Zonda bundle from release builds of the three programs, for the `.tar.zst` archive
# (`--archive`) and for `packaging/linux/build-appimage.sh`.
#
# Layout produced inside <stage-dir>:
#   bin/zonda-ui, bin/zondad, bin/zonda   (DT_RPATH=$ORIGIN/../lib)
#   lib/lib*.so.<ver>                     (FFmpeg and the libraries that only it needs, zero symlinks)
#   share/zonda-ui/install-linux.sh       (uninstalls an installed bundle)
#   share/applications/com.zonda.studio.desktop
#   share/icons/hicolor/<size>x<size>/apps/zonda-ui.png
#   share/doc/zonda-ui/                   (notices, licences of the fonts, LICENSE-FFMPEG.txt with --ffmpeg-license)
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"

BIN_DIR="${REPO_ROOT}/out"
STAGE_DIR="${REPO_ROOT}/out/bundle/stage"
ARCHIVE=""
FFMPEG_LICENSE=""
EXPECTED_VERSION=""
MAX_GLIBC=""

usage() {
  cat <<'EOF'
Usage: stage-bundle.sh [options]
  --bin-dir <dir>           Dir with zonda_ui, zondad and zonda_cli, built with --release (default: out)
  --stage-dir <dir>         Destination staging directory (recreated cleanly; default: out/bundle/stage)
  --archive <file>          Also pack the staged bundle into this .tar.zst
  --ffmpeg-license <file>   Optional FFmpeg license text to bundle
  --expected-version <ver>  Fail unless the staged `zonda --version` reports this version
  --max-glibc <ver>         Fail when a staged file needs a newer glibc than this
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --bin-dir) BIN_DIR="$2"; shift 2 ;;
    --stage-dir) STAGE_DIR="$2"; shift 2 ;;
    --archive) ARCHIVE="$2"; shift 2 ;;
    --ffmpeg-license) FFMPEG_LICENSE="$2"; shift 2 ;;
    --expected-version) EXPECTED_VERSION="$2"; shift 2 ;;
    --max-glibc) MAX_GLIBC="$2"; shift 2 ;;
    -h|--help) usage; exit 0 ;;
    *) echo "error: unknown argument: $1" >&2; usage >&2; exit 2 ;;
  esac
done

die() { echo "error: $*" >&2; exit 1; }
TOOLS=(patchelf readelf ldd)
[[ -z "${ARCHIVE}" ]] || TOOLS+=(tar zstd)
for tool in "${TOOLS[@]}"; do
  command -v "${tool}" >/dev/null || die "${tool} not found"
done
unset LD_LIBRARY_PATH

rm -rf "${STAGE_DIR}"
mkdir -p "${STAGE_DIR}/bin" "${STAGE_DIR}/lib" "${STAGE_DIR}/share/applications" \
  "${STAGE_DIR}/share/doc/zonda-ui" "${STAGE_DIR}/share/zonda-ui"

# 1. The programs, under the names that they have when installed.
PROGRAMS=(zonda-ui zondad zonda)
declare -A BUILT=([zonda-ui]=zonda_ui [zondad]=zondad [zonda]=zonda_cli)
for bin in "${PROGRAMS[@]}"; do
  [[ -x "${BIN_DIR}/${BUILT[${bin}]}" ]] || die "expected executable ${BIN_DIR}/${BUILT[${bin}]}"
  install -m 0755 "${BIN_DIR}/${BUILT[${bin}]}" "${STAGE_DIR}/bin/${bin}"
done

# 2. FFmpeg, and what only it needs. The other libraries that the programs link are part of every desktop
# system, and talk to its compositor, sound server, fonts, certificates and GPU drivers: those must be the
# system's own, and so must all that they need, or an older copy of ours would take its place in them too.
# So must what the GPU drivers use, and the rest of GLib, whose libraries only work with each other.
declare -A PATHS=() SYSTEM=()
while read -r name path; do
  PATHS["${name}"]="${path}"
done < <(ldd "${STAGE_DIR}"/bin/* | awk '$1 ~ /^lib/ && $2 == "=>" && $3 != "not" {print $1, $3}')
mapfile -t DIRECT < <(readelf -d "${STAGE_DIR}"/bin/* | sed -n 's/.*(NEEDED).*\[\(.*\)\]/\1/p' | sort -u)
is_direct() { printf '%s\n' "${DIRECT[@]}" | grep -qxF -- "$1"; }
for name in "${!PATHS[@]}"; do
  case "${name}" in
    libav*.so.*|libsw*.so.*) continue ;;
    libstdc++.so.*|libmvec.so.*|libdrm.so.*|libX*.so.*|libxcb*.so.*|libgio-2.0.so.*) ;;
    *) is_direct "${name}" || continue ;;
  esac
  SYSTEM["${name}"]=1
  while read -r needed; do
    SYSTEM["${needed}"]=1
  done < <(ldd "${PATHS[${name}]}" 2>/dev/null | awk '$2 == "=>" {print $1}')
done
for name in "${!PATHS[@]}"; do
  [[ -z "${SYSTEM[${name}]:-}" ]] || continue
  install -m 0644 "$(realpath "${PATHS[${name}]}")" "${STAGE_DIR}/lib/${name}"
done
[[ -n "$(find "${STAGE_DIR}/lib" -name 'libavcodec.so.*')" ]] || die "the programs do not link FFmpeg's shared libraries"

# Verify LGPL-only FFmpeg (ADR-0006): reject GPL/nonfree builds and GPL codec libs.
if command -v ffmpeg >/dev/null 2>&1; then
  if ffmpeg -hide_banner -buildconf | grep -qE -- '--enable-gpl|--enable-nonfree'; then
    die "refusing to stage bundle with GPL or nonfree FFmpeg (ADR-0006)"
  fi
fi
if [[ -n "$(find "${STAGE_DIR}/lib" -name 'libx264.so.*' -o -name 'libx265.so.*')" ]]; then
  die "refusing to stage GPL codec libraries (libx264/libx265) in bundle (ADR-0006)"
fi

# Only now, because the build's own paths may be how the libraries above were found: the programs find
# libraries in ../lib before the system's. It is DT_RPATH and not DT_RUNPATH, because only that holds for what
# the libraries need too, unless they have a path of their own, which would be one of the build machine.
patchelf --remove-rpath "${STAGE_DIR}"/lib/*
patchelf --force-rpath --set-rpath '$ORIGIN/../lib' "${STAGE_DIR}"/bin/*

# 3. The desktop entry, icons, installer and licences.
install -m 0644 "${SCRIPT_DIR}/com.zonda.studio.desktop" "${STAGE_DIR}/share/applications/com.zonda.studio.desktop"
install -m 0755 "${SCRIPT_DIR}/install.sh" "${STAGE_DIR}/share/zonda-ui/install-linux.sh"
for sz in 16 22 24 32 48 64 128 256 512; do
  icon="icons/hicolor/${sz}x${sz}/apps/zonda-ui.png"
  install -D -m 0644 "${REPO_ROOT}/packaging/${icon}" "${STAGE_DIR}/share/${icon}"
done
install -m 0644 "${REPO_ROOT}/LICENSE" "${REPO_ROOT}/THIRD-PARTY-NOTICES.md" "${REPO_ROOT}"/apps/text/fonts/LICENSE-*.txt "${STAGE_DIR}/share/doc/zonda-ui/"
if [[ -n "${FFMPEG_LICENSE}" ]]; then
  [[ -f "${FFMPEG_LICENSE}" ]] || die "FFmpeg license file not found: ${FFMPEG_LICENSE}"
  grep -qi 'GNU LESSER GENERAL PUBLIC LICENSE' "${FFMPEG_LICENSE}" \
    || die "FFmpeg license file does not appear to be LGPL: ${FFMPEG_LICENSE}"
  install -m 0644 "${FFMPEG_LICENSE}" "${STAGE_DIR}/share/doc/zonda-ui/LICENSE-FFMPEG.txt"
fi

# 4. Every library must come from where step 2 says.
stage_lib="$(realpath "${STAGE_DIR}/lib")"
for bin in "${PROGRAMS[@]}"; do
  while read -r name _ path _; do
    if [[ "${path}" == not ]]; then
      die "${bin} does not find ${name}"
    elif [[ -e "${stage_lib}/${name}" && "$(realpath "${path}")" != "${stage_lib}/${name}" ]]; then
      die "${bin} takes ${name} from ${path}, not from the bundle"
    fi
  done < <(ldd "${STAGE_DIR}/bin/${bin}" | grep -F '=>')
done

# 5. The oldest system that it runs on.
needs() { readelf -VW "${STAGE_DIR}"/bin/* "${STAGE_DIR}"/lib/* | grep -oE "Name: $1_[0-9.]+" | sed "s/.*_//" | sort -Vu | tail -n 1; }
glibc="$(needs GLIBC)"
echo "Needs glibc ${glibc}, libstdc++ GLIBCXX_$(needs GLIBCXX), and from the system:"
for name in "${DIRECT[@]}"; do
  [[ -z "${SYSTEM[${name}]:-}" ]] || echo "  ${name}"
done
if [[ -n "${MAX_GLIBC}" && "$(printf '%s\n' "${glibc}" "${MAX_GLIBC}" | sort -V | tail -n 1)" != "${MAX_GLIBC}" ]]; then
  die "it needs glibc ${glibc}, newer than ${MAX_GLIBC}"
fi

# 6. The programs start.
banner="$("${STAGE_DIR}/bin/zonda" --version)"
echo "Verified staged bin/zonda: ${banner}"
if [[ -n "${EXPECTED_VERSION}" && "${banner}" != "zonda ${EXPECTED_VERSION}" ]]; then
  die "zonda --version mismatch: expected 'zonda ${EXPECTED_VERSION}', got '${banner}'"
fi
"${STAGE_DIR}/bin/zondad" --help >/dev/null || die "bin/zondad does not start"
"${STAGE_DIR}/bin/zonda-ui" --help >/dev/null || die "bin/zonda-ui does not start"
echo "Staged Linux x64 bundle at ${STAGE_DIR} ($(find "${stage_lib}" -type f | wc -l) libraries, $(du -sh "${STAGE_DIR}" | cut -f1))"

if [[ -n "${ARCHIVE}" ]]; then
  mkdir -p "$(dirname "${ARCHIVE}")"
  tar --sort=name --owner=0 --group=0 --numeric-owner -cf - -C "${STAGE_DIR}" bin lib share \
    | zstd -q -19 -T0 -f -o "${ARCHIVE}"
  echo "Packed ${ARCHIVE} ($(stat -c '%s' "${ARCHIVE}") bytes)"
fi
