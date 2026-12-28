#!/usr/bin/env bash
# Stage a self-contained macOS arm64 Zonda.app bundle from built binaries, rewriting all
# non-system dylib dependencies into Contents/Frameworks/ and codesigning (ad-hoc by default,
# or Developer ID + Hardened Runtime with optional Apple notarization and stapling).
#
# Layout produced inside <stage-dir>/Zonda.app:
#   Contents/Info.plist
#   Contents/MacOS/{zonda-ui,zondad,zonda}
#   Contents/Frameworks/*.dylib     (full transitive non-system closure, @rpath / @loader_path)
#   Contents/Resources/library/     (the sounds and stickers that work without internet)
#   Contents/Resources/doc/         (LICENSE, notices, font licences, optional LICENSE-FFMPEG.txt)
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"

BIN_DIR="${REPO_ROOT}/out"
STAGE_DIR="${REPO_ROOT}/out/bundle/macos/stage"
VERSION=""
EXPECTED_VERSION=""
FFMPEG_LIB="${ZONDA_FFMPEG_LIB:-${ZONDA_FFMPEG_DIR:+${ZONDA_FFMPEG_DIR}/lib}}"
FFMPEG_LICENSE=""
ARCHIVE=""
DMG=""
SIGN_IDENTITY="-"
ENTITLEMENTS=""
NOTARIZE_KEY=""
NOTARIZE_KEY_ID=""
NOTARIZE_ISSUER=""

usage() {
  cat <<'EOF'
Usage: stage-bundle.sh [options]
  --bin-dir <dir>           Dir with zonda_ui, zondad and zonda_cli (default: out)
  --stage-dir <dir>         Destination staging directory (recreated cleanly)
  --version <ver>           Bundle version for Info.plist (default: scripts/release-changeset.py version)
  --expected-version <ver>  Fail unless staged binaries report this version via --version
  --ffmpeg-lib <dir>        Extra directory to search for FFmpeg dylibs (default: $ZONDA_FFMPEG_LIB or $ZONDA_FFMPEG_DIR/lib)
  --ffmpeg-license <file>   Optional FFmpeg license text to bundle as LICENSE-FFMPEG.txt
  --archive <file>          Also pack Zonda.app into this .tar.zst or .zip archive
  --dmg <file>              Also build a compressed .dmg containing Zonda.app
  --sign-identity <id>      Codesign identity (default: '-' for ad-hoc signing)
  --entitlements <file>     Entitlements plist for Hardened Runtime signing
                            (default: packaging/macos/entitlements.plist when --sign-identity != '-')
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
    --bin-dir) require_arg "$@"; BIN_DIR="$2"; shift 2 ;;
    --stage-dir) require_arg "$@"; STAGE_DIR="$2"; shift 2 ;;
    --version) require_arg "$@"; VERSION="$2"; shift 2 ;;
    --expected-version) require_arg "$@"; EXPECTED_VERSION="$2"; shift 2 ;;
    --ffmpeg-lib) require_arg "$@"; FFMPEG_LIB="$2"; shift 2 ;;
    --ffmpeg-license) require_arg "$@"; FFMPEG_LICENSE="$2"; shift 2 ;;
    --archive) require_arg "$@"; ARCHIVE="$2"; shift 2 ;;
    --dmg) require_arg "$@"; DMG="$2"; shift 2 ;;
    --sign-identity) require_arg "$@"; SIGN_IDENTITY="$2"; shift 2 ;;
    --entitlements) require_arg "$@"; ENTITLEMENTS="$2"; shift 2 ;;
    --notarize-key) require_arg "$@"; NOTARIZE_KEY="$2"; shift 2 ;;
    --notarize-key-id) require_arg "$@"; NOTARIZE_KEY_ID="$2"; shift 2 ;;
    --notarize-issuer) require_arg "$@"; NOTARIZE_ISSUER="$2"; shift 2 ;;
    -h|--help) usage; exit 0 ;;
    *) echo "error: unknown argument: $1" >&2; usage >&2; exit 2 ;;
  esac
done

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

CLEANUP_DIRS=()
cleanup() {
  for d in "${CLEANUP_DIRS[@]+"${CLEANUP_DIRS[@]}"}"; do
    [[ -n "${d}" ]] && rm -rf "${d}"
  done
}
trap cleanup EXIT

for tool in otool install_name_tool codesign iconutil sips python3; do
  command -v "${tool}" >/dev/null || die "${tool} not found"
done
if [[ "${ARCHIVE}" == *.tar.zst ]]; then
  command -v zstd >/dev/null || die "zstd not found"
fi
if [[ "${ARCHIVE}" == *.zip || "${NOTARIZE}" -eq 1 ]]; then
  command -v ditto >/dev/null || die "ditto not found"
fi
if [[ -n "${DMG}" ]]; then
  command -v hdiutil >/dev/null || die "hdiutil not found"
fi
if [[ "${NOTARIZE}" -eq 1 ]]; then
  command -v xcrun >/dev/null || die "xcrun not found"
  if [[ -n "${DMG}" ]]; then
    command -v spctl >/dev/null || die "spctl not found"
  fi
fi

if [[ -z "${VERSION}" ]]; then
  VERSION="$(python3 "${REPO_ROOT}/scripts/release-changeset.py" version)"
fi

unset DYLD_LIBRARY_PATH DYLD_FALLBACK_LIBRARY_PATH

rm -rf "${STAGE_DIR}"
APP_DIR="${STAGE_DIR}/Zonda.app"
MACOS_DIR="${APP_DIR}/Contents/MacOS"
FW_DIR="${APP_DIR}/Contents/Frameworks"
DOC_DIR="${APP_DIR}/Contents/Resources/doc"
mkdir -p "${MACOS_DIR}" "${FW_DIR}" "${DOC_DIR}"

# 1. Stage the three binaries under their installed names.
for pair in "zonda-ui:zonda_ui" "zondad:zondad" "zonda:zonda_cli"; do
  staged="${pair%%:*}"
  built="${pair##*:}"
  [[ -x "${BIN_DIR}/${built}" ]] || die "expected executable ${BIN_DIR}/${built}"
  cp -f "${BIN_DIR}/${built}" "${MACOS_DIR}/${staged}"
  chmod 0755 "${MACOS_DIR}/${staged}"
done

# 2. Build Contents/Resources/Zonda.icns and write Contents/Info.plist.
ICON_HICOLOR="${REPO_ROOT}/packaging/icons/hicolor"
for sz in 16 32 64 128 256 512; do
  [[ -f "${ICON_HICOLOR}/${sz}x${sz}/apps/zonda-ui.png" ]] \
    || die "missing macOS icon source ${ICON_HICOLOR}/${sz}x${sz}/apps/zonda-ui.png"
done
ICONSET_TMP="$(mktemp -d "${TMPDIR:-/tmp}/zonda-iconset.XXXXXX")"
CLEANUP_DIRS+=("${ICONSET_TMP}")
ICONSET_DIR="${ICONSET_TMP}/Zonda.iconset"
mkdir -p "${ICONSET_DIR}"
cp -f "${ICON_HICOLOR}/16x16/apps/zonda-ui.png"   "${ICONSET_DIR}/icon_16x16.png"
cp -f "${ICON_HICOLOR}/32x32/apps/zonda-ui.png"   "${ICONSET_DIR}/icon_16x16@2x.png"
cp -f "${ICON_HICOLOR}/32x32/apps/zonda-ui.png"   "${ICONSET_DIR}/icon_32x32.png"
cp -f "${ICON_HICOLOR}/64x64/apps/zonda-ui.png"   "${ICONSET_DIR}/icon_32x32@2x.png"
cp -f "${ICON_HICOLOR}/128x128/apps/zonda-ui.png" "${ICONSET_DIR}/icon_128x128.png"
cp -f "${ICON_HICOLOR}/256x256/apps/zonda-ui.png" "${ICONSET_DIR}/icon_128x128@2x.png"
cp -f "${ICON_HICOLOR}/256x256/apps/zonda-ui.png" "${ICONSET_DIR}/icon_256x256.png"
cp -f "${ICON_HICOLOR}/512x512/apps/zonda-ui.png" "${ICONSET_DIR}/icon_256x256@2x.png"
cp -f "${ICON_HICOLOR}/512x512/apps/zonda-ui.png" "${ICONSET_DIR}/icon_512x512.png"
sips -z 1024 1024 "${ICON_HICOLOR}/512x512/apps/zonda-ui.png" \
  --out "${ICONSET_DIR}/icon_512x512@2x.png" >/dev/null
ICNS_PATH="${APP_DIR}/Contents/Resources/Zonda.icns"
iconutil -c icns -o "${ICNS_PATH}" "${ICONSET_DIR}"
[[ -s "${ICNS_PATH}" ]] || die "failed to generate ${ICNS_PATH}"

cat > "${APP_DIR}/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>en</string>
  <key>CFBundleDisplayName</key>
  <string>Zonda</string>
  <key>CFBundleExecutable</key>
  <string>zonda-ui</string>
  <key>CFBundleIconFile</key>
  <string>Zonda</string>
  <key>CFBundleIdentifier</key>
  <string>com.zonda.studio</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>Zonda</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>${VERSION}</string>
  <key>CFBundleURLTypes</key>
  <array>
    <dict>
      <key>CFBundleURLName</key>
      <string>com.zonda.studio</string>
      <key>CFBundleURLSchemes</key>
      <array>
        <string>zonda</string>
      </array>
    </dict>
  </array>
  <key>CFBundleVersion</key>
  <string>${VERSION}</string>
  <key>LSMinimumSystemVersion</key>
  <string>13.0</string>
  <key>NSHighResolutionCapable</key>
  <true/>
</dict>
</plist>
EOF

# 3. Copy the full transitive closure of non-system dylibs and rewrite Mach-O install names.
python3 - "${MACOS_DIR}" "${FW_DIR}" "${FFMPEG_LIB}" <<'PY'
import os
import shutil
import subprocess
import sys
from pathlib import Path

macos_dir = Path(sys.argv[1])
fw_dir = Path(sys.argv[2])
ffmpeg_lib = sys.argv[3] if len(sys.argv) > 3 else ""

SYSTEM_PREFIXES = ("/System/Library/", "/usr/lib/")
SEARCH_DIRS = []
if ffmpeg_lib:
    SEARCH_DIRS.append(Path(ffmpeg_lib))
SEARCH_DIRS.extend([
    Path("/opt/homebrew/lib"),
    Path("/usr/local/lib"),
])


def is_system_ref(ref: str) -> bool:
    return ref.startswith(SYSTEM_PREFIXES)


def otool_deps(binary: Path) -> list[str]:
    out = subprocess.check_output(["otool", "-L", str(binary)], text=True)
    deps: list[str] = []
    for line in out.splitlines()[1:]:
        line = line.strip()
        if not line:
            continue
        ref = line.split(" (", 1)[0]
        deps.append(ref)
    return deps


def otool_rpaths(binary: Path) -> list[str]:
    out = subprocess.check_output(["otool", "-l", str(binary)], text=True)
    rpaths: list[str] = []
    lines = out.splitlines()
    for i, line in enumerate(lines):
        if line.strip() == "cmd LC_RPATH":
            for j in range(i + 1, min(i + 6, len(lines))):
                s = lines[j].strip()
                if s.startswith("path "):
                    rpaths.append(s.split(" ", 1)[1].split(" (offset", 1)[0])
                    break
    return rpaths


def resolve_ref(ref: str, owner_src: Path, owner_rpaths: list[str]) -> Path:
    if ref.startswith("/"):
        p = Path(ref)
        if p.exists():
            return p.resolve()
    elif ref.startswith("@loader_path/"):
        rel = ref[len("@loader_path/"):]
        cand = owner_src.parent / rel
        if cand.exists():
            return cand.resolve()
    elif ref.startswith("@executable_path/"):
        rel = ref[len("@executable_path/"):]
        cand = owner_src.parent / rel
        if cand.exists():
            return cand.resolve()
    elif ref.startswith("@rpath/"):
        rel = ref[len("@rpath/"):]
        for rp in owner_rpaths:
            if rp.startswith("@loader_path"):
                base = owner_src.parent / rp[len("@loader_path"):].lstrip("/")
            elif rp.startswith("/"):
                base = Path(rp)
            else:
                continue
            cand = base / rel
            if cand.exists():
                return cand.resolve()
        cand = owner_src.parent / rel
        if cand.exists():
            return cand.resolve()
        for d in SEARCH_DIRS:
            cand = d / rel
            if cand.exists():
                return cand.resolve()
            # Also search Homebrew Cellar opt libs if needed.
            if d == Path("/opt/homebrew/lib") and Path("/opt/homebrew/opt").is_dir():
                for opt_lib in Path("/opt/homebrew/opt").glob("*/lib/" + rel):
                    if opt_lib.exists():
                        return opt_lib.resolve()

    base_name = Path(ref).name
    for d in SEARCH_DIRS:
        cand = d / base_name
        if cand.exists():
            return cand.resolve()
    raise RuntimeError(f"cannot resolve non-system dylib reference {ref!r} from {owner_src}")


# Map bundled dylib basename -> original resolved source path.
bundled: dict[str, Path] = {}
# Map staged file path -> original source path (for resolving @loader_path/@rpath during BFS).
queue: list[tuple[Path, Path, bool]] = []

for exe in sorted(macos_dir.iterdir()):
    if exe.is_file():
        queue.append((exe, exe, True))

idx = 0
while idx < len(queue):
    staged_path, src_path, is_exe = queue[idx]
    idx += 1
    rpaths = otool_rpaths(src_path)
    deps = otool_deps(staged_path)
    # First entry of a dylib's otool -L is its own install ID; skip self-ID on dylibs.
    start = 0 if is_exe else 1
    for ref in deps[start:]:
        if is_system_ref(ref):
            continue
        if ref.startswith("@executable_path/../Frameworks/"):
            continue
        resolved = resolve_ref(ref, src_path, rpaths)
        target_name = Path(ref).name
        dest = fw_dir / target_name
        if target_name not in bundled:
            bundled[target_name] = resolved
            shutil.copy2(resolved, dest)
            os.chmod(dest, 0o755)
            queue.append((dest, resolved, False))
        elif bundled[target_name] != resolved:
            # Same soname referenced via symlink vs real path is fine if identical content.
            if bundled[target_name].resolve() != resolved.resolve():
                raise RuntimeError(
                    f"conflicting dylibs for {target_name}: {bundled[target_name]} vs {resolved}"
                )

if not any(name.startswith("libavcodec.") for name in bundled):
    raise RuntimeError("expected FFmpeg dylibs (libavcodec.*.dylib) in Contents/Frameworks")

gpl_libs = [
    name for name in sorted(bundled)
    if name.startswith(("libx264.", "libx265."))
]
if gpl_libs:
    raise RuntimeError(f"refusing to bundle GPL codec dylibs (ADR-0006): {', '.join(gpl_libs)}")

# Rewrite install names & rpaths on every bundled dylib and executable.
ffmpeg_prefixes: tuple[str, ...] = ()
if ffmpeg_lib:
    p = Path(ffmpeg_lib)
    ffmpeg_prefixes = tuple(
        {str(p), str(p.parent), str(p.resolve()), str(p.resolve().parent)}
    )


def is_build_rpath(rp: str) -> bool:
    if rp.startswith(("/opt/homebrew", "/usr/local", "/Users/")):
        return True
    return any(rp == pref or rp.startswith(pref + "/") for pref in ffmpeg_prefixes)

for name, src_path in sorted(bundled.items()):
    dylib = fw_dir / name
    subprocess.check_call(["install_name_tool", "-id", f"@rpath/{name}", str(dylib)])
    for rp in otool_rpaths(dylib):
        if is_build_rpath(rp):
            subprocess.check_call(["install_name_tool", "-delete_rpath", rp, str(dylib)])
    deps = otool_deps(dylib)
    for ref in deps[1:]:
        if is_system_ref(ref):
            continue
        dep_name = Path(ref).name
        if dep_name in bundled:
            new_ref = f"@loader_path/{dep_name}"
            if ref != new_ref:
                subprocess.check_call(["install_name_tool", "-change", ref, new_ref, str(dylib)])

for exe in sorted(macos_dir.iterdir()):
    if not exe.is_file():
        continue
    existing_rpaths = otool_rpaths(exe)
    for rp in existing_rpaths:
        if is_build_rpath(rp):
            subprocess.check_call(["install_name_tool", "-delete_rpath", rp, str(exe)])
    if "@executable_path/../Frameworks" not in existing_rpaths:
        subprocess.check_call(
            ["install_name_tool", "-add_rpath", "@executable_path/../Frameworks", str(exe)]
        )
    for ref in otool_deps(exe):
        if is_system_ref(ref):
            continue
        dep_name = Path(ref).name
        if dep_name in bundled:
            new_ref = f"@executable_path/../Frameworks/{dep_name}"
            if ref != new_ref:
                subprocess.check_call(["install_name_tool", "-change", ref, new_ref, str(exe)])

print(f"Bundled {len(bundled)} non-system dylibs into {fw_dir}")
PY

# 4. Verify zero non-relocated non-system references remain anywhere in the app bundle,
# and verify LGPL-only FFmpeg when ffmpeg binary is present.
for f in "${MACOS_DIR}"/* "${FW_DIR}"/*.dylib; do
  # Skip header line; for dylibs also skip the self install ID line.
  skip=2
  [[ "${f}" == *.dylib ]] && skip=3
  deps_list="$(otool -L "${f}" | tail -n +"${skip}" | awk 'NF {print $1}')"
  bad="$(printf '%s\n' "${deps_list}" | grep -v '^$' | grep -vE '^(/System/Library/|/usr/lib/|@executable_path/\.\./Frameworks/|@loader_path/)' || true)"
  if [[ -n "${bad}" ]]; then
    die "non-relocated dylib reference left in ${f}:\n${bad}"
  fi
  while IFS= read -r ref; do
    [[ -z "${ref}" ]] && continue
    case "${ref}" in
      @executable_path/../Frameworks/*)
        dep="${ref#@executable_path/../Frameworks/}"
        [[ -f "${FW_DIR}/${dep}" ]] || die "missing bundled dylib ${dep} referenced by ${f}"
        ;;
      @loader_path/*)
        dep="${ref#@loader_path/}"
        [[ -f "${FW_DIR}/${dep}" ]] || die "missing bundled dylib ${dep} referenced by ${f}"
        ;;
    esac
  done <<< "${deps_list}"
done
if [[ -n "${ZONDA_FFMPEG_DIR:-}" && -x "${ZONDA_FFMPEG_DIR}/bin/ffmpeg" ]]; then
  if "${ZONDA_FFMPEG_DIR}/bin/ffmpeg" -hide_banner -buildconf | grep -qE -- '--enable-gpl|--enable-nonfree'; then
    die "refusing to stage bundle with GPL or nonfree FFmpeg (ADR-0006)"
  fi
fi

# 5. Bundle notices and licences inside Zonda.app/Contents/Resources/doc/ and at archive root, and the starter library.
[[ -f "${REPO_ROOT}/LICENSE" ]] || die "root LICENSE file not found: ${REPO_ROOT}/LICENSE"
cp -f "${REPO_ROOT}/LICENSE" "${DOC_DIR}/LICENSE"
cp -f "${REPO_ROOT}/THIRD-PARTY-NOTICES.md" "${DOC_DIR}/THIRD-PARTY-NOTICES.md"
cp -f "${REPO_ROOT}/LICENSE" "${STAGE_DIR}/LICENSE"
cp -f "${REPO_ROOT}/THIRD-PARTY-NOTICES.md" "${STAGE_DIR}/THIRD-PARTY-NOTICES.md"
ARCHIVE_EXTRA=(LICENSE THIRD-PARTY-NOTICES.md)
for lic in "${REPO_ROOT}"/apps/text/fonts/LICENSE-*.txt; do
  [[ -f "${lic}" ]] && cp -f "${lic}" "${DOC_DIR}/$(basename "${lic}")"
done
python3 "${REPO_ROOT}/packaging/starter_library.py" stage "${APP_DIR}/Contents/Resources/library" \
  || die "the starter library can't be staged"
cp -f "${APP_DIR}/Contents/Resources/library/LICENSE-CC0-1.0.txt" "${DOC_DIR}/LICENSE-CC0-1.0.txt"
if [[ -n "${FFMPEG_LICENSE}" ]]; then
  [[ -f "${FFMPEG_LICENSE}" ]] || die "FFmpeg license file not found: ${FFMPEG_LICENSE}"
  grep -qi 'GNU LESSER GENERAL PUBLIC LICENSE' "${FFMPEG_LICENSE}" \
    || die "FFmpeg license file does not appear to be LGPL (ADR-0006): ${FFMPEG_LICENSE}"
  cp -f "${FFMPEG_LICENSE}" "${DOC_DIR}/LICENSE-FFMPEG.txt"
  cp -f "${FFMPEG_LICENSE}" "${STAGE_DIR}/LICENSE-FFMPEG.txt"
  ARCHIVE_EXTRA+=(LICENSE-FFMPEG.txt)
fi

# 6. Codesign Frameworks first, then executables, then the app bundle.
if [[ "${SIGN_IDENTITY}" == "-" ]]; then
  for dylib in "${FW_DIR}"/*.dylib; do
    codesign --force --sign - "${dylib}"
  done
  for exe in "${MACOS_DIR}"/*; do
    codesign --force --sign - "${exe}"
  done
  codesign --force --sign - "${APP_DIR}"
else
  for dylib in "${FW_DIR}"/*.dylib; do
    codesign --force --timestamp --options runtime --sign "${SIGN_IDENTITY}" "${dylib}"
  done
  for exe in "${MACOS_DIR}"/*; do
    codesign --force --timestamp --options runtime --entitlements "${ENTITLEMENTS}" --sign "${SIGN_IDENTITY}" "${exe}"
  done
  codesign --force --timestamp --options runtime --entitlements "${ENTITLEMENTS}" --sign "${SIGN_IDENTITY}" "${APP_DIR}"
  codesign --verify --deep --strict --verbose=2 "${APP_DIR}"
fi

# 7. Smoke-check all three binaries with DYLD_* unset.
for pair in "zonda:zonda" "zondad:zondad" "zonda-ui:zonda-ui"; do
  bin="${pair%%:*}"
  prefix="${pair##*:}"
  banner="$("${MACOS_DIR}/${bin}" --version)"
  echo "Verified staged Contents/MacOS/${bin}: ${banner}"
  if [[ -n "${EXPECTED_VERSION}" && "${banner}" != "${prefix} ${EXPECTED_VERSION}" ]]; then
    die "${bin} --version mismatch: expected '${prefix} ${EXPECTED_VERSION}', got '${banner}'"
  fi
  "${MACOS_DIR}/${bin}" --help >/dev/null || die "Contents/MacOS/${bin} --help failed"
done

echo "Staged macOS arm64 bundle at ${APP_DIR} ($(find "${FW_DIR}" -name '*.dylib' | wc -l | tr -d ' ') dylibs)"

# 8. Optional Apple notarization and stapling of Zonda.app (before archiving and DMG creation).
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

# 9. Optional archive (.tar.zst or .zip).
if [[ -n "${ARCHIVE}" ]]; then
  mkdir -p "$(dirname "${ARCHIVE}")"
  if [[ "${ARCHIVE}" == *.tar.zst ]]; then
    COPYFILE_DISABLE=1 tar -cf - -C "${STAGE_DIR}" Zonda.app "${ARCHIVE_EXTRA[@]}" | zstd -q -19 -T0 -f -o "${ARCHIVE}"
  elif [[ "${ARCHIVE}" == *.zip ]]; then
    ditto -c -k --sequesterRsrc "${STAGE_DIR}" "${ARCHIVE}"
  else
    die "unsupported archive extension for ${ARCHIVE} (expected .tar.zst or .zip)"
  fi
  echo "Packed ${ARCHIVE} ($(stat -f '%z' "${ARCHIVE}") bytes, sha256=$(shasum -a 256 "${ARCHIVE}" | awk '{print $1}'))"
fi

# 10. Optional DMG (signed, notarized, stapled, and Gatekeeper-assessed when configured).
if [[ -n "${DMG}" ]]; then
  mkdir -p "$(dirname "${DMG}")"
  DMG_SRC="$(mktemp -d "${TMPDIR:-/tmp}/zonda-dmg.XXXXXX")"
  CLEANUP_DIRS+=("${DMG_SRC}")
  cp -R "${APP_DIR}" "${DMG_SRC}/Zonda.app"
  ln -s /Applications "${DMG_SRC}/Applications"
  cp -f "${ICNS_PATH}" "${DMG_SRC}/.VolumeIcon.icns"
  if command -v SetFile >/dev/null 2>&1; then
    SetFile -a C "${DMG_SRC}"
  elif [[ -x /usr/bin/SetFile ]]; then
    /usr/bin/SetFile -a C "${DMG_SRC}"
  elif command -v xcrun >/dev/null 2>&1 && xcrun --find SetFile >/dev/null 2>&1; then
    xcrun SetFile -a C "${DMG_SRC}"
  fi
  hdiutil create -volname "Zonda" -srcfolder "${DMG_SRC}" -ov -format UDZO "${DMG}" >/dev/null
  if [[ "${SIGN_IDENTITY}" != "-" ]]; then
    codesign --force --timestamp --sign "${SIGN_IDENTITY}" "${DMG}"
    codesign --verify --verbose=2 "${DMG}"
  fi
  if [[ "${NOTARIZE}" -eq 1 ]]; then
    echo "Submitting ${DMG} for Apple notarization..."
    xcrun notarytool submit "${DMG}" \
      --key "${NOTARIZE_KEY}" \
      --key-id "${NOTARIZE_KEY_ID}" \
      --issuer "${NOTARIZE_ISSUER}" \
      --wait
    xcrun stapler staple "${DMG}"
    xcrun stapler validate "${DMG}"
    spctl --assess --type open --context context:primary-signature -vv "${DMG}"
    echo "Notarized and stapled ${DMG}"
  fi
  echo "Packed ${DMG} ($(stat -f '%z' "${DMG}") bytes, sha256=$(shasum -a 256 "${DMG}" | awk '{print $1}'))"
fi
