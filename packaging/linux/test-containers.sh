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
install -m 0755 "${SCRIPT_DIR}/verify-bundle-tree.sh" "${RELEASE_MOUNT}/verify-bundle-tree.sh"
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
      libwayland-client0 libxcb1 libxcb-randr0 libxcb-shm0 libxcb-render0 libxkbcommon0 \
      libx11-6 libxext6 libxrender1 libdrm2 \
      libfreetype6 libharfbuzz0b libfontconfig1 \
      libsystemd0 libdbus-1-3 libvulkan1
    # Handle Ubuntu t64 package naming cleanly.
    apt-get install -y -qq --no-install-recommends libcurl4t64 libpipewire-0.3-0t64 libglib2.0-0t64 \
      || apt-get install -y -qq --no-install-recommends libcurl4 libpipewire-0.3-0 libglib2.0-0
    ;;
  fedora)
    dnf install -y -q --setopt=install_weak_deps=False \
      ca-certificates tar zstd binutils file shadow-utils util-linux \
      libwayland-client libxcb libxkbcommon \
      libX11 libXext libXrender libdrm glib2 \
      freetype harfbuzz fontconfig \
      systemd-libs dbus-libs libcurl-minimal pipewire-libs vulkan-loader
    ;;
  arch)
    pacman -Syu --noconfirm --needed \
      ca-certificates tar zstd binutils file \
      wayland libxcb libxkbcommon \
      libx11 libxext libxrender libdrm glib2 \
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
  local args=(
    --root "${root}"
    --label "${DISTRO}:${label}"
    --check-user "zondatest"
  )
  [[ -z "${EXPECTED_VERSION}" ]] || args+=(--expected-version "${EXPECTED_VERSION}")
  [[ -z "${FORBIDDEN_BUILD_HOME}" ]] || args+=(--forbidden-home "${FORBIDDEN_BUILD_HOME}")
  [[ -z "${FORBIDDEN_BUILD_REPO}" ]] || args+=(--forbidden-repo "${FORBIDDEN_BUILD_REPO}")
  /release/verify-bundle-tree.sh "${args[@]}"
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
LOG_DIR="${WORK_DIR}/distro-logs"
mkdir -p "${LOG_DIR}"

declare -A PIDS IMAGES

for distro in "${DISTRO_LIST[@]}"; do
  case "${distro}" in
    ubuntu) image="${IMG_UBUNTU}" ;;
    fedora) image="${IMG_FEDORA}" ;;
    arch)   image="${IMG_ARCH}" ;;
    *) die "unknown distro '${distro}' (expected ubuntu, fedora, or arch)" ;;
  esac
  IMAGES["${distro}"]="${image}"
done

# Run clean-container smoke tests across all requested distros in parallel.
for distro in "${DISTRO_LIST[@]}"; do
  image="${IMAGES[${distro}]}"
  log_file="${LOG_DIR}/${distro}.log"
  (
    set -euo pipefail
    echo "=== Clean-container smoke test: ${distro} (${image}) via ${RUNTIME} ==="
    if [[ "${SKIP_PULL}" -eq 0 ]]; then
      "${RUNTIME}" pull "${image}"
    fi
    "${RUNTIME}" run --rm \
      -v "${RELEASE_MOUNT}:/release:ro" \
      "${image}" \
      bash /release/verify-inside.sh \
        "${distro}" \
        "${ARCHIVE_NAME}" \
        "${APPIMAGE_NAME}" \
        "${EXPECTED_VERSION}" \
        "${HOME:-}" \
        "${REPO_ROOT}"
  ) > "${log_file}" 2>&1 &
  PIDS["${distro}"]=$!
done

for distro in "${DISTRO_LIST[@]}"; do
  image="${IMAGES[${distro}]}"
  log_file="${LOG_DIR}/${distro}.log"
  if wait "${PIDS[${distro}]}"; then
    cat "${log_file}"
    echo "PASS: ${distro} (${image})"
  else
    cat "${log_file}" >&2
    echo "FAIL: ${distro} (${image})" >&2
    FAILED=1
  fi
done

if [[ "${FAILED}" -ne 0 ]]; then
  die "one or more clean-container smoke tests failed"
fi
echo "test-containers: all requested distros passed (${DISTROS})"
