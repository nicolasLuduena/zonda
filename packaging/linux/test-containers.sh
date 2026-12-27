#!/usr/bin/env bash
# Clean-system container smoke test for Zonda Linux release bundles (.tar.zst and .AppImage).
#
# Runs inside clean Ubuntu, Fedora, and Arch containers with ONLY runtime desktop libraries installed
# (no FFmpeg, no compilers, no -dev/-devel headers, no host HOME). Fails if:
#   - Any shared library is missing (`ldd` reports `not found`).
#   - Any bundled library resolves from the system instead of `$ORIGIN/../lib`.
#   - Any binary or bundled library carries an unexpected RPATH/RUNPATH.
#   - Any developer/host path appears in staged metadata, docs, desktop files, ELF strings, or doctor reports.
#   - Required third-party license notices or manifests are missing.
#   - The archive installer, zonda/zondad/zonda-ui, zonda doctor, uninstaller, or AppImage fail.
#
# See packaging/linux/clean-system-testing.md for what containers cannot verify (tracked in #217).
set -euo pipefail
umask 0022

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"

ARCHIVE=""
APPIMAGE=""
INSTALLER="${SCRIPT_DIR}/install.sh"
DISTROS="ubuntu,fedora,arch"
RUNTIME="auto"
EXPECTED_VERSION=""
SKIP_PULL=0

# Container images matching the glibc 2.43+ Linux bundle baseline. Override via env vars if needed.
IMG_UBUNTU="${ZONDA_CONTAINER_UBUNTU:-ubuntu:26.04}"
IMG_FEDORA="${ZONDA_CONTAINER_FEDORA:-fedora:44}"
IMG_ARCH="${ZONDA_CONTAINER_ARCH:-archlinux:latest}"

usage() {
  cat <<'EOF'
Usage: test-containers.sh --archive <zonda-*.tar.zst> [options]
  --archive <file>                Path to zonda-<ver>-linux-x64.tar.zst (required)
  --appimage <file>               Path to Zonda-<ver>-x86_64.AppImage (optional; tested when provided)
  --installer <file>              Path to install-linux.sh (default: packaging/linux/install.sh)
  --distros <csv>                 Comma-separated distros to test: ubuntu,fedora,arch (default: all three)
  --runtime <auto|docker|podman>  Container runtime (default: auto)
  --expected-version <ver>        Assert `zonda --version` outputs `zonda <ver>`
  --skip-pull                     Do not pull images before running (use local cache only)
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --archive) ARCHIVE="$2"; shift 2 ;;
    --appimage) APPIMAGE="$2"; shift 2 ;;
    --installer) INSTALLER="$2"; shift 2 ;;
    --distros) DISTROS="$2"; shift 2 ;;
    --runtime) RUNTIME="$2"; shift 2 ;;
    --expected-version) EXPECTED_VERSION="$2"; shift 2 ;;
    --skip-pull) SKIP_PULL=1; shift ;;
    -h|--help) usage; exit 0 ;;
    *) echo "error: unknown argument: $1" >&2; usage >&2; exit 2 ;;
  esac
done

die() { echo "test-containers: error: $*" >&2; exit 1; }

[[ -n "${ARCHIVE}" && -f "${ARCHIVE}" ]] || die "--archive must point to an existing .tar.zst file"
[[ -f "${INSTALLER}" ]] || die "--installer not found: ${INSTALLER}"
if [[ -n "${APPIMAGE}" && ! -f "${APPIMAGE}" ]]; then
  die "--appimage not found: ${APPIMAGE}"
fi

if [[ "${RUNTIME}" == "auto" ]]; then
  if command -v docker >/dev/null 2>&1 && docker info >/dev/null 2>&1; then
    RUNTIME="docker"
  elif command -v podman >/dev/null 2>&1 && podman info >/dev/null 2>&1; then
    RUNTIME="podman"
  else
    die "neither docker nor podman is available and running"
  fi
fi

WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/zonda-container-test.XXXXXX")"
trap 'rm -rf "${WORK_DIR}"' EXIT
chmod 0755 "${WORK_DIR}"

RELEASE_MOUNT="${WORK_DIR}/release"
mkdir -p "${RELEASE_MOUNT}"
chmod 0755 "${RELEASE_MOUNT}"
ARCHIVE_NAME="$(basename "${ARCHIVE}")"
install -m 0644 "${ARCHIVE}" "${RELEASE_MOUNT}/${ARCHIVE_NAME}"
install -m 0755 "${INSTALLER}" "${RELEASE_MOUNT}/install-linux.sh"
APPIMAGE_NAME=""
if [[ -n "${APPIMAGE}" ]]; then
  APPIMAGE_NAME="$(basename "${APPIMAGE}")"
  install -m 0755 "${APPIMAGE}" "${RELEASE_MOUNT}/${APPIMAGE_NAME}"
fi

# Write the in-container verification script (executed inside every clean distro container).
cat > "${RELEASE_MOUNT}/verify-inside.sh" <<'INNER_EOF'
#!/usr/bin/env bash
set -euo pipefail

DISTRO="$1"
ARCHIVE_NAME="$2"
APPIMAGE_NAME="$3"
EXPECTED_VERSION="$4"
FORBIDDEN_BUILD_HOME="$5"
FORBIDDEN_BUILD_REPO="$6"

die() { echo "[${DISTRO}] FAIL: $*" >&2; exit 1; }
log() { echo "[${DISTRO}] $*"; }

# 1. Install minimal desktop runtime libraries ONLY (no compilers, no -dev/-devel, no FFmpeg).
case "${DISTRO}" in
  ubuntu)
    export DEBIAN_FRONTEND=noninteractive
    apt-get update -qq
    apt-get install -y -qq --no-install-recommends \
      ca-certificates tar zstd binutils file \
      libwayland-client0 libxcb1 libxcb-randr0 libxkbcommon0 \
      libfreetype6 libharfbuzz0b libfontconfig1 \
      libsystemd0 libdbus-1-3 libvulkan1
    # Handle Ubuntu t64 package naming cleanly.
    apt-get install -y -qq --no-install-recommends libcurl4t64 libpipewire-0.3-0t64 \
      || apt-get install -y -qq --no-install-recommends libcurl4 libpipewire-0.3-0
    ;;
  fedora)
    dnf install -y -q --setopt=install_weak_deps=False \
      ca-certificates tar zstd binutils file shadow-utils \
      libwayland-client libxcb libxkbcommon \
      freetype harfbuzz fontconfig \
      systemd-libs dbus-libs libcurl-minimal pipewire-libs vulkan-loader
    ;;
  arch)
    pacman -Syu --noconfirm --needed \
      ca-certificates tar zstd binutils file \
      wayland libxcb libxkbcommon \
      freetype2 harfbuzz fontconfig \
      systemd-libs dbus curl libpipewire vulkan-icd-loader >/dev/null
    ;;
  *)
    die "unsupported distro: ${DISTRO}"
    ;;
esac

# Assert FFmpeg is NOT installed on the clean system so bundled FFmpeg is genuinely tested.
if command -v ffmpeg >/dev/null 2>&1; then
  die "clean container unexpectedly already has ffmpeg on PATH"
fi

# Create a clean unprivileged user with no host paths or dev tools.
useradd -m -s /bin/bash zondatest 2>/dev/null || true

cat > /tmp/run-as-user.sh <<'USER_EOF'
#!/usr/bin/env bash
set -euo pipefail

DISTRO="$1"
ARCHIVE_NAME="$2"
APPIMAGE_NAME="$3"
EXPECTED_VERSION="$4"
FORBIDDEN_BUILD_HOME="$5"
FORBIDDEN_BUILD_REPO="$6"

die() { echo "[${DISTRO}] FAIL: $*" >&2; exit 1; }
log() { echo "[${DISTRO}] $*"; }

unset LD_LIBRARY_PATH ZONDA_RUNTIME_DIR ZONDA_CONFIG_DIR ZONDA_PROJECTS_DIR
export XDG_RUNTIME_DIR="/tmp/zondatest-rt"
mkdir -p "${XDG_RUNTIME_DIR}"
chmod 0700 "${XDG_RUNTIME_DIR}"

check_tree() {
  local label="$1"
  local root="$2"
  local lib_real
  lib_real="$(realpath "${root}/lib")"

  log "${label}: checking RPATH and ldd for bin/* and lib/*"
  for bin in zonda zondad zonda-ui; do
    local bpath="${root}/bin/${bin}"
    [[ -x "${bpath}" ]] || die "${label}: missing executable ${bpath}"
    local rpath
    rpath="$(readelf -d "${bpath}" | sed -n 's/.*(\(RPATH\|RUNPATH\)).*\[\(.*\)\]/\2/p')"
    [[ "${rpath}" == '$ORIGIN/../lib' ]] || die "${label}: ${bin} unexpected RPATH/RUNPATH '${rpath}'"

    while read -r name arrow path rest; do
      [[ "${arrow}" == "=>" ]] || continue
      if [[ "${path}" == "not" ]]; then
        die "${label}: ${bin} is missing shared library ${name}"
      fi
      if [[ -e "${lib_real}/${name}" ]]; then
        local resolved
        resolved="$(realpath "${path}")"
        [[ "${resolved}" == "${lib_real}/${name}" ]] \
          || die "${label}: ${bin} resolved ${name} to ${resolved} instead of bundled ${lib_real}/${name}"
      fi
    done < <(ldd "${bpath}")
  done

  # Bundled libraries have RPATH stripped (programs set DT_RPATH=$ORIGIN/../lib), so pass
  # LD_LIBRARY_PATH="${lib_real}" only to this direct `.so` probe so sibling bundled libs resolve
  # while any missing system dependency still fails with `=> not found`.
  for libf in "${root}"/lib/*; do
    [[ -f "${libf}" ]] || continue
    local lrpath
    lrpath="$(readelf -d "${libf}" | sed -n 's/.*(\(RPATH\|RUNPATH\)).*\[\(.*\)\]/\2/p')"
    [[ -z "${lrpath}" ]] || die "${label}: $(basename "${libf}") has non-empty RPATH/RUNPATH '${lrpath}'"
    if LD_LIBRARY_PATH="${lib_real}" ldd "${libf}" 2>/dev/null | grep -Fq "=> not found"; then
      die "${label}: $(basename "${libf}") has unresolved dependencies: $(LD_LIBRARY_PATH="${lib_real}" ldd "${libf}" | grep -F 'not found')"
    fi
  done

  log "${label}: checking required third-party notices and license manifests"
  local doc="${root}/share/doc/zonda-ui"
  for req in \
    THIRD-PARTY-NOTICES.md \
    BLOOD-LICENSE.txt \
    BLOOD-THIRD-PARTY-NOTICES.md \
    UNICODE-LICENSE.txt \
    LICENSE-OFL-1.1.txt \
    LICENSE-Noto-COLRv1.txt \
    LICENSES-MANIFEST.md \
    LICENSES-MANIFEST.json \
    FFMPEG-BUILD-INFO.txt; do
    [[ -s "${doc}/${req}" ]] || die "${label}: missing or empty license file ${doc}/${req}"
  done

  log "${label}: scanning metadata/docs and binaries for developer paths"
  local dev_pats=("/home/" "/home/runner" "/__w/" "/.cache/zonda" "/Users/")
  [[ -z "${FORBIDDEN_BUILD_HOME}" || "${FORBIDDEN_BUILD_HOME}" == "/" ]] || dev_pats+=("${FORBIDDEN_BUILD_HOME}")
  [[ -z "${FORBIDDEN_BUILD_REPO}" || "${FORBIDDEN_BUILD_REPO}" == "/" ]] || dev_pats+=("${FORBIDDEN_BUILD_REPO}")
  for pat in "${dev_pats[@]}"; do
    if grep -rnF -- "${pat}" "${root}/share/applications" "${doc}" >/dev/null 2>&1; then
      die "${label}: found developer path '${pat}' in staged metadata/docs"
    fi
  done
  local elf_pats=("/home/runner/" "/__w/" "/.cache/zonda")
  [[ -z "${FORBIDDEN_BUILD_HOME}" || "${FORBIDDEN_BUILD_HOME}" == "/" ]] || elf_pats+=("${FORBIDDEN_BUILD_HOME}")
  [[ -z "${FORBIDDEN_BUILD_REPO}" || "${FORBIDDEN_BUILD_REPO}" == "/" ]] || elf_pats+=("${FORBIDDEN_BUILD_REPO}")
  for elf in "${root}"/bin/* "${root}"/lib/*; do
    [[ -f "${elf}" ]] || continue
    for pat in "${elf_pats[@]}"; do
      if strings -n 8 "${elf}" 2>/dev/null | grep -Fq -- "${pat}"; then
        die "${label}: binary $(basename "${elf}") contains developer path '${pat}'"
      fi
    done
  done

  log "${label}: running binaries"
  local ver
  ver="$("${root}/bin/zonda" --version)"
  log "${label}: zonda --version => ${ver}"
  if [[ -n "${EXPECTED_VERSION}" && "${ver}" != "zonda ${EXPECTED_VERSION}" ]]; then
    die "${label}: version mismatch: expected 'zonda ${EXPECTED_VERSION}', got '${ver}'"
  fi
  "${root}/bin/zonda" --help >/dev/null || die "${label}: zonda --help failed"
  "${root}/bin/zondad" --help >/dev/null || die "${label}: zondad --help failed"
  "${root}/bin/zonda-ui" --help >/dev/null || die "${label}: zonda-ui --help failed"

  local doc_json
  doc_json="$("${root}/bin/zonda" doctor --json)" || die "${label}: zonda doctor --json failed"
  for key in '"system"' '"compositor"' '"gpu"' '"sound"' '"ffmpeg"' '"whisper"' '"agents"' '"daemon"'; do
    [[ "${doc_json}" == *"${key}"* ]] || die "${label}: zonda doctor --json missing key ${key}"
  done

  local rpt="/tmp/zonda-doctor-${label}.md"
  "${root}/bin/zonda" doctor --report "${rpt}" >/dev/null || die "${label}: zonda doctor --report failed"
  [[ -s "${rpt}" ]] || die "${label}: doctor report is empty"
  if grep -Fq "zondatest" "${rpt}" || grep -Fq "${HOME}" "${rpt}"; then
    die "${label}: doctor report leaked personal path or username!"
  fi
  rm -f "${rpt}"
}

# --- Test 1: .tar.zst archive install, verify, uninstall ---
log "installing archive ${ARCHIVE_NAME} via install-linux.sh"
/release/install-linux.sh --archive "/release/${ARCHIVE_NAME}"
PREFIX="${HOME}/.local/lib/zonda-ui"
check_tree "archive" "${PREFIX}"

log "testing uninstall"
"${PREFIX}/share/zonda-ui/install-linux.sh" --uninstall
[[ ! -e "${PREFIX}" ]] || die "archive uninstall left ${PREFIX} behind"

# --- Test 2: .AppImage (extract-and-run + extracted tree inspection) ---
if [[ -n "${APPIMAGE_NAME}" ]]; then
  log "testing AppImage ${APPIMAGE_NAME} (extract-and-run)"
  APPIMAGE_EXTRACT_AND_RUN=1 "/release/${APPIMAGE_NAME}" --help >/dev/null \
    || die "AppImage --help failed under APPIMAGE_EXTRACT_AND_RUN=1"

  EXTRACT_DIR="$(mktemp -d)"
  (
    cd "${EXTRACT_DIR}"
    "/release/${APPIMAGE_NAME}" --appimage-extract >/dev/null
  )
  check_tree "appimage" "${EXTRACT_DIR}/squashfs-root/usr"
  rm -rf "${EXTRACT_DIR}"
fi

log "ALL CHECKS PASSED"
USER_EOF
chmod 0755 /tmp/run-as-user.sh

su - zondatest -c "/tmp/run-as-user.sh $(printf '%q ' "${DISTRO}" "${ARCHIVE_NAME}" "${APPIMAGE_NAME}" "${EXPECTED_VERSION}" "${FORBIDDEN_BUILD_HOME}" "${FORBIDDEN_BUILD_REPO}")"
INNER_EOF
chmod 0755 "${RELEASE_MOUNT}/verify-inside.sh"

IFS=',' read -ra DISTRO_LIST <<< "${DISTROS}"
FAILED=0

for distro in "${DISTRO_LIST[@]}"; do
  case "${distro}" in
    ubuntu) image="${IMG_UBUNTU}" ;;
    fedora) image="${IMG_FEDORA}" ;;
    arch)   image="${IMG_ARCH}" ;;
    *) die "unknown distro '${distro}' (expected ubuntu, fedora, or arch)" ;;
  esac

  echo "=== Clean-container smoke test: ${distro} (${image}) via ${RUNTIME} ==="
  if [[ "${SKIP_PULL}" -eq 0 ]]; then
    "${RUNTIME}" pull "${image}"
  fi

  if "${RUNTIME}" run --rm \
    -v "${RELEASE_MOUNT}:/release:ro" \
    "${image}" \
    bash /release/verify-inside.sh \
      "${distro}" \
      "${ARCHIVE_NAME}" \
      "${APPIMAGE_NAME}" \
      "${EXPECTED_VERSION}" \
      "${HOME:-}" \
      "${REPO_ROOT}"; then
    echo "PASS: ${distro} (${image})"
  else
    echo "FAIL: ${distro} (${image})" >&2
    FAILED=1
  fi
done

if [[ "${FAILED}" -ne 0 ]]; then
  die "one or more clean-container smoke tests failed"
fi
echo "test-containers: all requested distros passed (${DISTROS})"
