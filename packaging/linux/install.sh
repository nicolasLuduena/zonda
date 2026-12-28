#!/usr/bin/env bash
# Per-user Linux installer for Zonda's bundle (`zonda-<ver>-linux-x64.tar.zst`).
#
# Installs into `$HOME/.local/lib/zonda-ui` (configurable via `--prefix`), writes a
# `rune-update`-compatible `install.json` receipt of what it installed, which `--uninstall` goes by,
# links `zonda-ui` and `zonda` into `$HOME/.local/bin`, and registers the desktop entry + icons.
#
# Examples:
#   curl -fsSL https://github.com/nicolasLuduena/zonda/releases/latest/download/install-linux.sh | bash
#   ./install-linux.sh --version 0.3.0
#   ./install-linux.sh --archive ./zonda-0.3.0-linux-x64.tar.zst
#   ./install-linux.sh --uninstall
set -euo pipefail

REPO="${ZONDA_GITHUB_REPO:-nicolasLuduena/zonda}"
APP_NAME="Zonda"
PKG_NAME="zonda-ui"
CLI_NAME="zonda"
WM_CLASS="com.zonda.studio"
URL_SCHEME="zonda"
DEFAULT_PREFIX="${HOME}/.local/lib/${PKG_NAME}"

PREFIX="${DEFAULT_PREFIX}"
VERSION=""
ARCHIVE_PATH=""
CHANNEL=""
REGISTER_XDG=1
UNINSTALL=0
NO_VERIFY=0

usage() {
  cat <<'EOF'
Usage: install-linux.sh [options]
  --version <ver>     Install a specific release version (e.g. 0.3.0; default: latest)
  --archive <path>    Install from a local zonda-<ver>-linux-x64.tar.zst archive
  --prefix <dir>      Install directory (default: ~/.local/lib/zonda-ui)
  --channel <ch>      Override install.json channel (default: inferred from the version)
  --no-xdg            Skip ~/.local/share desktop entry and icon registration
  --uninstall         Uninstall Zonda from --prefix and remove managed symlinks/XDG entries
  -h, --help          Show this help text
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --version) VERSION="$2"; shift 2 ;;
    --archive) ARCHIVE_PATH="$2"; shift 2 ;;
    --prefix) PREFIX="$2"; shift 2 ;;
    --channel) CHANNEL="$2"; shift 2 ;;
    --no-xdg) REGISTER_XDG=0; shift ;;
    --uninstall) UNINSTALL=1; shift ;;
    --no-verify) NO_VERIFY=1; shift ;;
    -h|--help) usage; exit 0 ;;
    *) echo "error: unknown argument: $1" >&2; usage >&2; exit 2 ;;
  esac
done

if [[ "$(uname -s)" != "Linux" ]]; then
  echo "error: this installer is for Linux only (detected $(uname -s))" >&2
  exit 1
fi
if [[ "$(uname -m)" != "x86_64" ]]; then
  echo "error: prebuilt Linux bundles currently support x86_64 only (detected $(uname -m))" >&2
  exit 1
fi

# Canonicalize prefix safely (reject root, $HOME, XDG base directories, and traversal).
if [[ -z "${PREFIX}" ]]; then
  echo "error: --prefix must not be empty" >&2
  exit 1
fi
case "/${PREFIX}/" in
  *"/../"*)
    echo "error: install prefix must not contain '..' traversal segments: '${PREFIX}'" >&2
    exit 1
    ;;
esac
PREFIX="$(realpath -ms -- "${PREFIX}")"
if [[ -L "${PREFIX}" || ( -e "${PREFIX}" && ! -d "${PREFIX}" ) ]]; then
  echo "error: refusing ${PREFIX}: it exists and is not a regular directory" >&2
  exit 1
fi
# The receipt and the list of installed files, which say what to remove.
for record in install.json share "share/${PKG_NAME}" "share/${PKG_NAME}/files"; do
  if [[ -L "${PREFIX}/${record}" ]]; then
    echo "error: refusing ${PREFIX}: its ${record} is a symlink" >&2
    exit 1
  fi
done

# The checks compare where the folders really are, so that no symlink on the way hides one.
REAL_PREFIX="$(realpath -m -- "${PREFIX}")"
for exact_forbidden in "/" "/usr" "/usr/local" "${HOME}"; do
  if [[ "${REAL_PREFIX}" == "$(realpath -m -- "${exact_forbidden}")" ]]; then
    echo "error: refusing unsafe or reserved install prefix '${PREFIX}'" >&2
    exit 1
  fi
done

for xdg_forbidden in \
  "${XDG_DATA_HOME:-}" \
  "${XDG_CONFIG_HOME:-}" \
  "${XDG_STATE_HOME:-}" \
  "${XDG_CACHE_HOME:-}" \
  "${HOME}/.local/share" \
  "${HOME}/.config" \
  "${HOME}/.local/state" \
  "${HOME}/.cache"; do
  [[ -n "${xdg_forbidden}" ]] || continue
  forb_clean="$(realpath -m -- "${xdg_forbidden}")"
  if [[ "${REAL_PREFIX}" == "${forb_clean}" || "${REAL_PREFIX}" == "${forb_clean}/"* ]]; then
    echo "error: refusing XDG-reserved install prefix '${PREFIX}'" >&2
    exit 1
  fi
done

LOCAL_BIN="${HOME}/.local/bin"
XDG_DATA_DIR="${XDG_DATA_HOME:-${HOME}/.local/share}"

remove_managed_symlink() {
  local link_path="$1"
  local expected_target="$2"
  if [[ -L "${link_path}" ]]; then
    local actual_target
    actual_target="$(readlink "${link_path}" || true)"
    if [[ "${actual_target}" == "${expected_target}" ]]; then
      rm -f "${link_path}"
    fi
  fi
}

# Whether the receipt of the installation in PREFIX says that it wrote this icon.
wrote_icon() {
  local esc="${1//\\/\\\\}"
  esc="${esc//\"/\\\"}"
  [[ -f "$1" && ! -L "$1" && -f "${PREFIX}/install.json" ]] \
    && grep -aFq "\"${esc}\"" \
      <(LC_ALL=C grep -azoE '"installed_icons": *\[([[:space:],]|"([^"\]|\\.)*")*\]' "${PREFIX}/install.json")
}

# Removes the files that an installation in this folder brought, and the folders that this leaves empty.
# v0.3.0 kept no list of them, but always had the same ones.
FILE_LIST="share/${PKG_NAME}/files"
remove_installed_files() (
  cd -P -- "$1"
  shopt -s nullglob
  if [[ -f "${FILE_LIST}" ]]; then
    mapfile -t files < "${FILE_LIST}"
  else
    files=(
      bin/{"${PKG_NAME}",zondad,"${CLI_NAME}"}
      lib/lib*.so.*
      "share/applications/${WM_CLASS}.desktop"
      "share/${PKG_NAME}/install-linux.sh"
      "share/${PKG_NAME}/library/index.json"
      "share/${PKG_NAME}/library/LICENSE-CC0-1.0.txt"
      share/icons/hicolor/*/apps/"${PKG_NAME}.png"
      "share/doc/${PKG_NAME}/LICENSE"
      "share/doc/${PKG_NAME}/THIRD-PARTY-NOTICES.md"
      share/doc/"${PKG_NAME}"/LICENSE-*.txt
      "share/doc/${PKG_NAME}/BLOOD-LICENSE.txt"
      "share/doc/${PKG_NAME}/BLOOD-THIRD-PARTY-NOTICES.md"
      "share/doc/${PKG_NAME}/UNICODE-LICENSE.txt"
      "share/doc/${PKG_NAME}/LICENSES-MANIFEST.md"
      "share/doc/${PKG_NAME}/LICENSES-MANIFEST.json"
      "share/doc/${PKG_NAME}/FFMPEG-BUILD-INFO.txt"
    )
    for f in share/"${PKG_NAME}"/library/*; do
      if [[ "$(basename -- "${f}")" =~ ^[0-9a-f]{64}$ ]]; then
        files+=("${f}")
      fi
    done
  fi
  for file in "${files[@]}" "${FILE_LIST}"; do
    folder="$(dirname -- "${file}")"
    # Not in a folder that is a symlink, nor outside this one.
    [[ -d "${folder}" && "$(realpath -- "${folder}")" == "${PWD}/${folder}" ]] || continue
    rm -f -- "${file}" && rmdir -p --ignore-fail-on-non-empty -- "${folder}" || true
  done
)

refresh_xdg() {
  if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q "${XDG_DATA_DIR}/applications" 2>/dev/null || true
  fi
  if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -q -t -f "${XDG_DATA_DIR}/icons/hicolor" 2>/dev/null || true
  elif command -v gtk4-update-icon-cache >/dev/null 2>&1; then
    gtk4-update-icon-cache -q -t -f "${XDG_DATA_DIR}/icons/hicolor" 2>/dev/null || true
  fi
}

if [[ "${UNINSTALL}" -eq 1 ]]; then
  RECEIPT="${PREFIX}/install.json"
  if [[ ! -f "${RECEIPT}" ]]; then
    echo "error: ${RECEIPT} not found; nothing to uninstall" >&2
    exit 1
  fi
  # Stop daemon cleanly before uninstalling.
  if [[ -x "${PREFIX}/bin/${CLI_NAME}" ]]; then
    "${PREFIX}/bin/${CLI_NAME}" daemon stop >/dev/null 2>&1 || true
  fi

  # Only the desktop entry and icons that this installation wrote.
  DESKTOP_FILE="${XDG_DATA_DIR}/applications/${WM_CLASS}.desktop"
  if [[ ! -L "${DESKTOP_FILE}" ]] && grep -Fxq "X-Rune-Managed=true" "${DESKTOP_FILE}" 2>/dev/null \
    && grep -Fxq "X-Rune-Prefix=${PREFIX//\\/\\\\}" "${DESKTOP_FILE}"; then
    rm -f "${DESKTOP_FILE}"
  fi
  for icon in "${XDG_DATA_DIR}"/icons/hicolor/*/apps/"${PKG_NAME}.png"; do
    if wrote_icon "${icon}"; then
      rm -f "${icon}"
    fi
  done
  refresh_xdg
  remove_managed_symlink "${LOCAL_BIN}/${PKG_NAME}" "${PREFIX}/bin/${PKG_NAME}"
  remove_managed_symlink "${LOCAL_BIN}/${CLI_NAME}" "${PREFIX}/bin/${CLI_NAME}"

  # The receipt goes last, so that what was interrupted can be run again.
  remove_installed_files "${PREFIX}"
  rm -f "${RECEIPT}"
  if rmdir "${PREFIX}" 2>/dev/null; then
    echo "Uninstalled ${APP_NAME} from ${PREFIX}"
  else
    echo "Uninstalled ${APP_NAME}, but kept ${PREFIX}: it has files that are not ${APP_NAME}'s"
  fi
  exit 0
fi

# Refuse overwriting non-empty directory that lacks a Zonda install.json or contains user data.
if [[ -e "${PREFIX}" ]]; then
  for sentinel in storage zonda.sqlite zonda.db; do
    if [[ -e "${PREFIX}/${sentinel}" ]]; then
      echo "error: refusing to overwrite ${PREFIX} (contains user data '${sentinel}')" >&2
      exit 1
    fi
  done
  if [[ -n "$(ls -A "${PREFIX}" 2>/dev/null)" && ! -f "${PREFIX}/install.json" ]]; then
    echo "error: refusing to overwrite non-empty directory ${PREFIX} without an existing install.json" >&2
    exit 1
  fi
fi

# Verify zstd extraction tool is available.
EXTRACT_MODE=""
if command -v tar >/dev/null 2>&1 && tar --help 2>&1 | grep -q -- '--zstd' && command -v zstd >/dev/null 2>&1; then
  EXTRACT_MODE="tar-zstd"
elif command -v zstd >/dev/null 2>&1 && command -v tar >/dev/null 2>&1; then
  EXTRACT_MODE="pipe-zstd"
else
  echo "error: 'zstd' and 'tar' are required to unpack Zonda's .tar.zst bundle (install package 'zstd')." >&2
  exit 1
fi

WORK_DIR="$(mktemp -d)"
trap 'rm -rf "${WORK_DIR}"' EXIT

if [[ -z "${ARCHIVE_PATH}" ]]; then
  if ! command -v curl >/dev/null 2>&1; then
    echo "error: 'curl' is required to download Zonda releases" >&2
    exit 1
  fi
  if [[ -z "${VERSION}" ]]; then
    # The checksums name the archive, and with it the version.
    LATEST_URL="https://github.com/${REPO}/releases/latest/download/SHA256SUMS.txt"
    echo "Looking for the latest Zonda release..."
    LATEST_SUMS="${WORK_DIR}/latest.txt"
    curl --proto '=https' --tlsv1.2 -fsSL --retry 3 --retry-delay 2 "${LATEST_URL}" -o "${LATEST_SUMS}"
    VERSION="$(sed -n 's/^[0-9a-f]*  zonda-\([0-9A-Za-z.-]*\)-linux-x64\.tar\.zst$/\1/p' "${LATEST_SUMS}" | head -n 1)"
    if [[ -z "${VERSION}" ]]; then
      echo "error: could not parse version from ${LATEST_URL}" >&2
      exit 1
    fi
  fi
  VERSION="${VERSION#v}"
  ASSET_NAME="zonda-${VERSION}-linux-x64.tar.zst"
  BASE_URL="https://github.com/${REPO}/releases/download/v${VERSION}"
  ARCHIVE_PATH="${WORK_DIR}/${ASSET_NAME}"

  echo "Downloading ${ASSET_NAME}..."
  curl --proto '=https' --tlsv1.2 -fL --retry 3 --retry-delay 2 "${BASE_URL}/${ASSET_NAME}" -o "${ARCHIVE_PATH}"

  if [[ "${NO_VERIFY}" -eq 0 ]]; then
    SUMS_PATH="${WORK_DIR}/SHA256SUMS.txt"
    echo "Verifying SHA-256 checksum..."
    curl --proto '=https' --tlsv1.2 -fsSL --retry 3 --retry-delay 2 "${BASE_URL}/SHA256SUMS.txt" -o "${SUMS_PATH}"
    expected_hash="$(awk -v f="${ASSET_NAME}" '$2 == f {print $1}' "${SUMS_PATH}" | head -n 1)"
    if [[ -z "${expected_hash}" ]]; then
      echo "error: ${ASSET_NAME} not listed in SHA256SUMS.txt" >&2
      exit 1
    fi
    printf '%s  %s\n' "${expected_hash}" "${ARCHIVE_PATH}" | sha256sum -c - >/dev/null
  fi
else
  if [[ ! -f "${ARCHIVE_PATH}" ]]; then
    echo "error: archive not found: ${ARCHIVE_PATH}" >&2
    exit 1
  fi
fi

PARENT_DIR="$(dirname "${PREFIX}")"
PREFIX_BASE="$(basename "${PREFIX}")"
mkdir -p "${PARENT_DIR}"

STAGE_DIR="${PARENT_DIR}/.${PREFIX_BASE}.install-$$"
rm -rf "${STAGE_DIR}"
mkdir -p "${STAGE_DIR}"
cleanup_stage() {
  rm -rf "${WORK_DIR}" "${STAGE_DIR}"
}
trap cleanup_stage EXIT

echo "Extracting bundle into staging directory..."
if [[ "${EXTRACT_MODE}" == "tar-zstd" ]]; then
  tar --zstd -xf "${ARCHIVE_PATH}" -C "${STAGE_DIR}"
else
  zstd -dc "${ARCHIVE_PATH}" | tar -xf - -C "${STAGE_DIR}"
fi

# Our bundles hold only files and folders. A symlink could make the steps below read or write elsewhere.
if [[ -n "$(find "${STAGE_DIR}" ! -type f ! -type d)" ]]; then
  echo "error: the archive holds something other than files and folders, such as a symlink" >&2
  exit 1
fi
if [[ ! -x "${STAGE_DIR}/bin/${PKG_NAME}" ]]; then
  echo "error: extracted archive is missing bin/${PKG_NAME}" >&2
  exit 1
fi

# Verify that the staged programs start here, and infer the channel from their version (`zonda <ver>`).
banner="$("${STAGE_DIR}/bin/${CLI_NAME}" --version)"
echo "Verified staged binary: ${banner}"
if [[ -z "${CHANNEL}" ]]; then
  case "${banner}" in
    *-beta*) CHANNEL="beta" ;;
    *-*) CHANNEL="dev" ;;
    *) CHANNEL="stable" ;;
  esac
fi

# Stop any running daemon before swapping an existing installation.
if [[ -x "${PREFIX}/bin/${CLI_NAME}" ]]; then
  "${PREFIX}/bin/${CLI_NAME}" daemon stop >/dev/null 2>&1 || true
fi

# Register XDG desktop entry + hicolor icons (only overwriting Zonda-managed files).
INSTALLED_ICONS_JSON="[]"
XDG_REGISTERED="false"

if [[ "${REGISTER_XDG}" -eq 1 ]]; then
  APPS_DIR="${XDG_DATA_DIR}/applications"
  DESKTOP_FILE="${APPS_DIR}/${WM_CLASS}.desktop"
  mkdir -p "${APPS_DIR}"

  can_write_desktop=1
  if [[ -e "${DESKTOP_FILE}" || -L "${DESKTOP_FILE}" ]]; then
    if [[ -L "${DESKTOP_FILE}" ]] || ! grep -Fq "X-Rune-Managed=true" "${DESKTOP_FILE}" 2>/dev/null; then
      echo "Note: preserving existing unmanaged desktop entry ${DESKTOP_FILE}"
      can_write_desktop=0
    fi
  fi

  if [[ "${can_write_desktop}" -eq 1 ]]; then
    # Escape backslashes for Desktop Entry string values.
    esc_prefix="${PREFIX//\\/\\\\}"
    esc_exec="${PREFIX}/bin/${PKG_NAME}"
    esc_exec="${esc_exec//\\/\\\\}"
    if [[ "${esc_exec}" == *' '* ]]; then
      esc_exec="\"${esc_exec}\""
    fi
    tmp_desktop="${APPS_DIR}/.${WM_CLASS}.desktop.tmp-$$"
    cat > "${tmp_desktop}" <<EOF
[Desktop Entry]
Type=Application
Name=${APP_NAME}
GenericName=Creative Studio & Media Workspace
Comment=Local-first, non-destructive creative studio and media composition workspace
Exec=${esc_exec} %U
Icon=${PKG_NAME}
StartupWMClass=${WM_CLASS}
Categories=AudioVideo;Video;Graphics;AudioVideoEditing;
Terminal=false
MimeType=x-scheme-handler/${URL_SCHEME};
X-Rune-Managed=true
X-Rune-Prefix=${esc_prefix}
EOF
    chmod 0644 "${tmp_desktop}"
    mv -f "${tmp_desktop}" "${DESKTOP_FILE}"
    XDG_REGISTERED="true"
  fi

  icons_json_entries=()
  for sz in 16 22 24 32 48 64 128 256 512; do
    src_icon="${STAGE_DIR}/share/icons/hicolor/${sz}x${sz}/apps/${PKG_NAME}.png"
    [[ -f "${src_icon}" ]] || continue
    dst_dir="${XDG_DATA_DIR}/icons/hicolor/${sz}x${sz}/apps"
    dst_icon="${dst_dir}/${PKG_NAME}.png"
    esc_icon="${dst_icon//\\/\\\\}"
    esc_icon="${esc_icon//\"/\\\"}"
    if [[ -e "${dst_icon}" || -L "${dst_icon}" ]] && ! wrote_icon "${dst_icon}"; then
      echo "Note: preserving existing unmanaged icon ${dst_icon}"
      continue
    fi
    mkdir -p "${dst_dir}"
    install -m 0644 "${src_icon}" "${dst_icon}"
    icons_json_entries+=("\"${esc_icon}\"")
  done

  if [[ "${#icons_json_entries[@]}" -gt 0 ]]; then
    INSTALLED_ICONS_JSON="[$(IFS=,; echo "${icons_json_entries[*]}")]"
  fi

  refresh_xdg
fi

# What `--uninstall` and the next installation remove. It names no empty folders, so there may be none.
find "${STAGE_DIR}" -mindepth 1 -type d -empty -delete
mkdir -p "${STAGE_DIR}/share/${PKG_NAME}"
(cd "${STAGE_DIR}" && find bin lib share -type f 2>/dev/null || true) > "${WORK_DIR}/files"
install -m 0644 "${WORK_DIR}/files" "${STAGE_DIR}/${FILE_LIST}"

# Write rune-update's InstallReceipt (`schema: 1`), which `--uninstall` reads too.
NOW_SECS="$(date +%s)"
cat > "${STAGE_DIR}/install.json" <<EOF
{
  "schema": 1,
  "channel": "${CHANNEL}",
  "installed_at": ${NOW_SECS},
  "xdg_registered": ${XDG_REGISTERED},
  "installed_icons": ${INSTALLED_ICONS_JSON}
}
EOF
chmod 0644 "${STAGE_DIR}/install.json"

# Swap staged directory into place with rollback protection.
if [[ -d "${PREFIX}" ]]; then
  BACKUP_DIR="${PARENT_DIR}/.${PREFIX_BASE}.rollback-$$"
  rm -rf "${BACKUP_DIR}"
  mv "${PREFIX}" "${BACKUP_DIR}"
  if ! mv "${STAGE_DIR}" "${PREFIX}"; then
    mv "${BACKUP_DIR}" "${PREFIX}" || true
    echo "error: failed to move staged installation into ${PREFIX}" >&2
    exit 1
  fi
  remove_installed_files "${BACKUP_DIR}"
  rm -f "${BACKUP_DIR}/install.json"
  if ! rmdir "${BACKUP_DIR}" 2>/dev/null; then
    echo "Note: ${PREFIX} had files that are not ${APP_NAME}'s, which are now in ${BACKUP_DIR}"
  fi
else
  mv "${STAGE_DIR}" "${PREFIX}"
fi

# Install CLI & GUI symlinks into ~/.local/bin without clobbering unmanaged files.
mkdir -p "${LOCAL_BIN}"
install_symlink() {
  local name="$1"
  local target="$2"
  local link="${LOCAL_BIN}/${name}"
  if [[ -e "${link}" || -L "${link}" ]]; then
    if [[ ! -L "${link}" ]] || [[ "$(readlink "${link}" || true)" != "${target}" ]]; then
      echo "Note: preserving existing unmanaged ${link}"
      return 0
    fi
  fi
  ln -sfn "${target}" "${link}"
}

install_symlink "${PKG_NAME}" "${PREFIX}/bin/${PKG_NAME}"
install_symlink "${CLI_NAME}" "${PREFIX}/bin/${CLI_NAME}"

echo ""
echo "Installed ${APP_NAME} (${banner}) to ${PREFIX}"
echo "  GUI launcher: ${LOCAL_BIN}/${PKG_NAME}"
echo "  CLI command:  ${LOCAL_BIN}/${CLI_NAME}"
if [[ "${XDG_REGISTERED}" == "true" ]]; then
  echo "  Desktop entry: ${XDG_DATA_DIR}/applications/${WM_CLASS}.desktop"
fi
if [[ ":${PATH}:" != *":${LOCAL_BIN}:"* ]]; then
  echo "  Note: add '${LOCAL_BIN}' to your PATH to run '${PKG_NAME}' and '${CLI_NAME}' from any shell."
fi
uninstall=("${PREFIX}/share/${PKG_NAME}/install-linux.sh" --uninstall)
if [[ "${PREFIX}" != "${DEFAULT_PREFIX}" ]]; then
  uninstall+=(--prefix "${PREFIX}")
fi
echo "  To uninstall:$(printf ' %q' "${uninstall[@]}")"
