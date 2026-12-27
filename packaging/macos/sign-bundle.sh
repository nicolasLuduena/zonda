#!/usr/bin/env bash
# Sign, optionally notarize, repack (.tar.zst), and build the DMG from an unsigned
# macOS arm64 Zonda.app archive in an isolated signing job (no repo build code).
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

INPUT_ARCHIVE=""
OUT_ARCHIVE=""
OUT_DMG=""
SIGN_IDENTITY="-"
ENTITLEMENTS=""
NOTARIZE_KEY=""
NOTARIZE_KEY_ID=""
NOTARIZE_ISSUER=""

usage() {
  cat <<'EOF'
Usage: sign-bundle.sh [options]
  --input-archive <file>    Verified unsigned zonda-*-macos-arm64.tar.zst
  --out-archive <file>      Destination signed .tar.zst archive
  --out-dmg <file>          Destination compressed .dmg containing Zonda.app
  --sign-identity <id>      Codesign identity (default: '-' for ad-hoc fallback)
  --entitlements <file>     Entitlements plist (default: packaging/macos/entitlements.plist)
  --notarize-key <p8-file>  App Store Connect API private key (.p8) for notarization
  --notarize-key-id <id>    App Store Connect API Key ID for notarization
  --notarize-issuer <uuid>  App Store Connect API Issuer UUID for notarization
EOF
}

die() { echo "error: $*" >&2; exit 1; }

require_arg() {
  [[ $# -ge 2 ]] || die "missing value for $1"
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --input-archive) require_arg "$@"; INPUT_ARCHIVE="$2"; shift 2 ;;
    --out-archive) require_arg "$@"; OUT_ARCHIVE="$2"; shift 2 ;;
    --out-dmg) require_arg "$@"; OUT_DMG="$2"; shift 2 ;;
    --sign-identity) require_arg "$@"; SIGN_IDENTITY="$2"; shift 2 ;;
    --entitlements) require_arg "$@"; ENTITLEMENTS="$2"; shift 2 ;;
    --notarize-key) require_arg "$@"; NOTARIZE_KEY="$2"; shift 2 ;;
    --notarize-key-id) require_arg "$@"; NOTARIZE_KEY_ID="$2"; shift 2 ;;
    --notarize-issuer) require_arg "$@"; NOTARIZE_ISSUER="$2"; shift 2 ;;
    -h|--help) usage; exit 0 ;;
    *) echo "error: unknown argument: $1" >&2; usage >&2; exit 2 ;;
  esac
done

[[ -n "${INPUT_ARCHIVE}" && -f "${INPUT_ARCHIVE}" ]] || die "missing --input-archive: ${INPUT_ARCHIVE}"
[[ -n "${OUT_ARCHIVE}" ]] || die "missing --out-archive"
[[ -n "${OUT_DMG}" ]] || die "missing --out-dmg"
[[ -n "${SIGN_IDENTITY}" ]] || die "--sign-identity must not be empty"

NOTARIZE=0
if [[ -n "${NOTARIZE_KEY}" || -n "${NOTARIZE_KEY_ID}" || -n "${NOTARIZE_ISSUER}" ]]; then
  if [[ -z "${NOTARIZE_KEY}" || -z "${NOTARIZE_KEY_ID}" || -z "${NOTARIZE_ISSUER}" ]]; then
    die "--notarize-key, --notarize-key-id, and --notarize-issuer must all be provided together"
  fi
  if [[ "${SIGN_IDENTITY}" == "-" ]]; then
    die "notarization requires a Developer ID --sign-identity (cannot notarize ad-hoc '-' signature)"
  fi
  [[ -f "${NOTARIZE_KEY}" ]] || die "notarization API key file not found: ${NOTARIZE_KEY}"
  NOTARIZE=1
fi

if [[ "${SIGN_IDENTITY}" != "-" ]]; then
  if [[ -z "${ENTITLEMENTS}" ]]; then
    ENTITLEMENTS="${SCRIPT_DIR}/entitlements.plist"
  fi
  [[ -f "${ENTITLEMENTS}" ]] || die "entitlements plist not found: ${ENTITLEMENTS}"
fi

for tool in python3 codesign tar zstd hdiutil; do
  command -v "${tool}" >/dev/null || die "${tool} not found"
done
if [[ "${NOTARIZE}" -eq 1 ]]; then
  for tool in ditto xcrun spctl; do
    command -v "${tool}" >/dev/null || die "${tool} not found"
  done
fi

CLEANUP_DIRS=()
cleanup() {
  for d in "${CLEANUP_DIRS[@]+"${CLEANUP_DIRS[@]}"}"; do
    [[ -n "${d}" ]] && rm -rf "${d}"
  done
}
trap cleanup EXIT

WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/zonda-sign-macos.XXXXXX")"
CLEANUP_DIRS+=("${WORK_DIR}")

# Fail-closed extraction: rejects symlinks, hardlinks, special files, traversal,
# and any member outside Zonda.app/ or the allowlisted top-level license files.
python3 "${SCRIPT_DIR}/safe-extract-archive.py" "${INPUT_ARCHIVE}" "${WORK_DIR}"

APP_DIR="${WORK_DIR}/Zonda.app"
MACOS_DIR="${APP_DIR}/Contents/MacOS"
FW_DIR="${APP_DIR}/Contents/Frameworks"
ICNS_PATH="${APP_DIR}/Contents/Resources/Zonda.icns"

# Defensive symlink checks even after safe extraction.
if [[ -n "$(find "${WORK_DIR}" -type l -print -quit)" ]]; then
  die "extracted archive unexpectedly contains a symlink"
fi
[[ ! -L "${APP_DIR}" && -d "${APP_DIR}" ]] || die "unsigned archive missing Zonda.app directory"
[[ ! -L "${ICNS_PATH}" && -f "${ICNS_PATH}" ]] || die "unsigned archive missing regular file Zonda.app/Contents/Resources/Zonda.icns"
for bin in zonda-ui zondad zonda; do
  [[ ! -L "${MACOS_DIR}/${bin}" && -f "${MACOS_DIR}/${bin}" && -x "${MACOS_DIR}/${bin}" ]] \
    || die "unsigned archive missing regular executable Contents/MacOS/${bin}"
done

if [[ "${SIGN_IDENTITY}" == "-" ]]; then
  codesign --verify --deep --strict --verbose=2 "${APP_DIR}"
  echo "Verified ad-hoc signature on ${APP_DIR}"
else
  for dylib in "${FW_DIR}"/*.dylib; do
    [[ ! -L "${dylib}" && -f "${dylib}" ]] || continue
    codesign --force --timestamp --options runtime --sign "${SIGN_IDENTITY}" "${dylib}"
  done
  for exe in "${MACOS_DIR}"/*; do
    [[ ! -L "${exe}" && -f "${exe}" ]] || continue
    codesign --force --timestamp --options runtime --entitlements "${ENTITLEMENTS}" --sign "${SIGN_IDENTITY}" "${exe}"
  done
  codesign --force --timestamp --options runtime --entitlements "${ENTITLEMENTS}" --sign "${SIGN_IDENTITY}" "${APP_DIR}"
  codesign --verify --deep --strict --verbose=2 "${APP_DIR}"
  echo "Developer ID signed and verified ${APP_DIR}"
fi

if [[ "${NOTARIZE}" -eq 1 ]]; then
  notary_tmp="$(mktemp -d "${TMPDIR:-/tmp}/zonda-notary.XXXXXX")"
  CLEANUP_DIRS+=("${notary_tmp}")
  notary_zip="${notary_tmp}/Zonda.app.zip"
  ditto -c -k --keepParent "${APP_DIR}" "${notary_zip}"
  echo "Submitting ${APP_DIR} for Apple notarization..."
  xcrun notarytool submit "${notary_zip}" \
    --key "${NOTARIZE_KEY}" \
    --key-id "${NOTARIZE_KEY_ID}" \
    --issuer "${NOTARIZE_ISSUER}" \
    --wait
  xcrun stapler staple "${APP_DIR}"
  xcrun stapler validate "${APP_DIR}"
  echo "Notarized and stapled ${APP_DIR}"
fi

ARCHIVE_EXTRA=()
for extra in LICENSE THIRD-PARTY-NOTICES.md LICENSE-FFMPEG.txt; do
  if [[ ! -L "${WORK_DIR}/${extra}" && -f "${WORK_DIR}/${extra}" ]]; then
    ARCHIVE_EXTRA+=("${extra}")
  fi
done

mkdir -p "$(dirname "${OUT_ARCHIVE}")" "$(dirname "${OUT_DMG}")"
if [[ "${SIGN_IDENTITY}" == "-" ]]; then
  cp -Pf "${INPUT_ARCHIVE}" "${OUT_ARCHIVE}"
else
  COPYFILE_DISABLE=1 tar -cf - -C "${WORK_DIR}" Zonda.app "${ARCHIVE_EXTRA[@]+"${ARCHIVE_EXTRA[@]}"}" \
    | zstd -q -19 -T0 -f -o "${OUT_ARCHIVE}"
fi
archive_bytes="$(wc -c < "${OUT_ARCHIVE}" | tr -d ' ')"
archive_sha="$(python3 -c 'import hashlib, pathlib, sys; print(hashlib.sha256(pathlib.Path(sys.argv[1]).read_bytes()).hexdigest())' "${OUT_ARCHIVE}")"
echo "Packed ${OUT_ARCHIVE} (${archive_bytes} bytes, sha256=${archive_sha})"

DMG_SRC="$(mktemp -d "${TMPDIR:-/tmp}/zonda-dmg.XXXXXX")"
CLEANUP_DIRS+=("${DMG_SRC}")
cp -RP "${APP_DIR}" "${DMG_SRC}/Zonda.app"
ln -s /Applications "${DMG_SRC}/Applications"
cp -Pf "${ICNS_PATH}" "${DMG_SRC}/.VolumeIcon.icns"
if command -v SetFile >/dev/null 2>&1; then
  SetFile -a C "${DMG_SRC}"
elif [[ -x /usr/bin/SetFile ]]; then
  /usr/bin/SetFile -a C "${DMG_SRC}"
elif command -v xcrun >/dev/null 2>&1 && xcrun --find SetFile >/dev/null 2>&1; then
  xcrun SetFile -a C "${DMG_SRC}"
fi
hdiutil create -volname "Zonda" -srcfolder "${DMG_SRC}" -ov -format UDZO "${OUT_DMG}" >/dev/null
if [[ "${SIGN_IDENTITY}" != "-" ]]; then
  codesign --force --timestamp --sign "${SIGN_IDENTITY}" "${OUT_DMG}"
  codesign --verify --verbose=2 "${OUT_DMG}"
fi
if [[ "${NOTARIZE}" -eq 1 ]]; then
  echo "Submitting ${OUT_DMG} for Apple notarization..."
  xcrun notarytool submit "${OUT_DMG}" \
    --key "${NOTARIZE_KEY}" \
    --key-id "${NOTARIZE_KEY_ID}" \
    --issuer "${NOTARIZE_ISSUER}" \
    --wait
  xcrun stapler staple "${OUT_DMG}"
  xcrun stapler validate "${OUT_DMG}"
  spctl --assess --type open --context context:primary-signature -vv "${OUT_DMG}"
  echo "Notarized and stapled ${OUT_DMG}"
fi
dmg_bytes="$(wc -c < "${OUT_DMG}" | tr -d ' ')"
dmg_sha="$(python3 -c 'import hashlib, pathlib, sys; print(hashlib.sha256(pathlib.Path(sys.argv[1]).read_bytes()).hexdigest())' "${OUT_DMG}")"
echo "Packed ${OUT_DMG} (${dmg_bytes} bytes, sha256=${dmg_sha})"
