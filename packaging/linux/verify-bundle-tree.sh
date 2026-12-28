#!/usr/bin/env bash
# Verifies an installed or extracted Zonda Linux bundle tree (`bin/`, `lib/`, `share/`).
# Used both inside clean distro containers (`packaging/linux/test-containers.sh`) and by
# behavioral unit tests (`packaging/linux/test_release_hardening.py`).
set -euo pipefail

LABEL="bundle"
ROOT=""
EXPECTED_VERSION=""
FORBIDDEN_BUILD_HOME=""
FORBIDDEN_BUILD_REPO=""
CHECK_USER=""

usage() {
  cat <<'EOF'
Usage: verify-bundle-tree.sh --root <dir> [options]
  --root <dir>              Bundle root containing bin/, lib/, share/ (required)
  --label <name>            Label for log/error messages (default: bundle)
  --expected-version <ver>  Assert `zonda --version` outputs `zonda <ver>`
  --forbidden-home <path>   Fail if this build-host HOME path appears in metadata/docs or ELF strings
  --forbidden-repo <path>   Fail if this build-host repo path appears in metadata/docs or ELF strings
  --check-user <name>       Also assert `zonda doctor --report` does not contain this username
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --root) ROOT="$2"; shift 2 ;;
    --label) LABEL="$2"; shift 2 ;;
    --expected-version) EXPECTED_VERSION="$2"; shift 2 ;;
    --forbidden-home) FORBIDDEN_BUILD_HOME="$2"; shift 2 ;;
    --forbidden-repo) FORBIDDEN_BUILD_REPO="$2"; shift 2 ;;
    --check-user) CHECK_USER="$2"; shift 2 ;;
    -h|--help) usage; exit 0 ;;
    *) echo "verify-bundle-tree: unknown argument: $1" >&2; usage >&2; exit 2 ;;
  esac
done

die() { echo "[${LABEL}] FAIL: $*" >&2; exit 1; }
log() { echo "[${LABEL}] $*"; }

[[ -n "${ROOT}" && -d "${ROOT}" ]] || die "--root must point to an existing bundle directory"

lib_real="$(realpath "${ROOT}/lib")"

log "checking RPATH and ldd for bin/* and lib/*"
for bin in zonda zondad zonda-ui; do
  bpath="${ROOT}/bin/${bin}"
  [[ -x "${bpath}" ]] || die "missing executable ${bpath}"
  rpath="$(readelf -d "${bpath}" | sed -n 's/.*(\(RPATH\|RUNPATH\)).*\[\(.*\)\]/\2/p')"
  [[ "${rpath}" == '$ORIGIN/../lib' ]] || die "${bin} unexpected RPATH/RUNPATH '${rpath}'"

  while read -r name arrow path rest; do
    [[ "${arrow}" == "=>" ]] || continue
    if [[ "${path}" == "not" ]]; then
      die "${bin} is missing shared library ${name}"
    fi
    if [[ -e "${lib_real}/${name}" ]]; then
      resolved="$(realpath "${path}")"
      [[ "${resolved}" == "${lib_real}/${name}" ]] \
        || die "${bin} resolved ${name} to ${resolved} instead of bundled ${lib_real}/${name}"
    fi
  done < <(ldd "${bpath}")
done

# Bundled libraries have RPATH stripped (programs set DT_RPATH=$ORIGIN/../lib), so pass
# LD_LIBRARY_PATH="${lib_real}" only to this direct `.so` probe so sibling bundled libs resolve
# while any missing system dependency still fails with `=> not found`.
for libf in "${ROOT}"/lib/*; do
  [[ -f "${libf}" ]] || continue
  lrpath="$(readelf -d "${libf}" | sed -n 's/.*(\(RPATH\|RUNPATH\)).*\[\(.*\)\]/\2/p')"
  [[ -z "${lrpath}" ]] || die "$(basename "${libf}") has non-empty RPATH/RUNPATH '${lrpath}'"
  if LD_LIBRARY_PATH="${lib_real}" ldd "${libf}" 2>/dev/null | grep -Fq "=> not found"; then
    die "$(basename "${libf}") has unresolved dependencies: $(LD_LIBRARY_PATH="${lib_real}" ldd "${libf}" | grep -F 'not found')"
  fi
done

log "checking required third-party notices and license manifests"
doc="${ROOT}/share/doc/zonda-ui"
for req in \
  LICENSE \
  THIRD-PARTY-NOTICES.md \
  BLOOD-LICENSE.txt \
  BLOOD-THIRD-PARTY-NOTICES.md \
  UNICODE-LICENSE.txt \
  LICENSE-OFL-1.1.txt \
  LICENSE-Noto-COLRv1.txt \
  LICENSE-CC0-1.0.txt \
  LICENSES-MANIFEST.md \
  LICENSES-MANIFEST.json \
  FFMPEG-BUILD-INFO.txt; do
  [[ -s "${doc}/${req}" ]] || die "missing or empty license file ${doc}/${req}"
done

# Without Python, which the containers don't have: every file is named by its SHA-256.
log "checking the starter library"
library="${ROOT}/share/zonda-ui/library"
[[ ! -L "${library}" && -d "${library}" ]] || die "missing or non-directory starter library ${library}"
[[ ! -L "${library}/index.json" && -f "${library}/index.json" && -s "${library}/index.json" ]] \
  || die "missing or empty starter library ${library}/index.json"
[[ ! -L "${library}/LICENSE-CC0-1.0.txt" && -f "${library}/LICENSE-CC0-1.0.txt" && -s "${library}/LICENSE-CC0-1.0.txt" ]] \
  || die "missing or empty starter library ${library}/LICENSE-CC0-1.0.txt"
library_files=0
library_bytes=0
while IFS= read -r -d '' f; do
  name="$(basename "${f}")"
  [[ ! -L "${f}" && -f "${f}" ]] || die "starter library entry ${name} is not an ordinary file"
  fbytes="$(wc -c < "${f}")"
  library_bytes=$((library_bytes + fbytes))
  case "${name}" in index.json|LICENSE-CC0-1.0.txt) continue ;; esac
  [[ "${name}" =~ ^[0-9a-f]{64}$ ]] || die "starter library file ${name} is not in its list"
  [[ "$(sha256sum < "${f}")" == "${name}  -" ]] || die "starter library file ${name} is damaged"
  grep -qF -- "\"${name}\"" "${library}/index.json" || die "starter library file ${name} is not in its list"
  library_files=$((library_files + 1))
done < <(find "${library}" -mindepth 1 -maxdepth 1 -print0)
listed="$((grep -oE '"sha256": ?"[0-9a-f]{64}"' "${library}/index.json" || true) | sort -u | wc -l)"
[[ "${library_files}" -gt 0 && "${library_files}" -eq "${listed}" ]] \
  || die "starter library has ${library_files} of its ${listed} files"
[[ "${library_bytes}" -lt 10000000 ]] || die "starter library has ${library_bytes} bytes, not fewer than 10 MB"

log "scanning metadata/docs and binaries for developer paths"
dev_pats=("/home/" "/home/runner" "/__w/" "/.cache/zonda" "/Users/")
[[ -z "${FORBIDDEN_BUILD_HOME}" || "${FORBIDDEN_BUILD_HOME}" == "/" ]] || dev_pats+=("${FORBIDDEN_BUILD_HOME}")
[[ -z "${FORBIDDEN_BUILD_REPO}" || "${FORBIDDEN_BUILD_REPO}" == "/" ]] || dev_pats+=("${FORBIDDEN_BUILD_REPO}")
for pat in "${dev_pats[@]}"; do
  if grep -rnF -- "${pat}" "${ROOT}/share/applications" "${doc}" >/dev/null 2>&1; then
    die "found developer path '${pat}' in staged metadata/docs"
  fi
done

elf_pats=("/home/runner/" "/__w/" "/.cache/zonda")
[[ -z "${FORBIDDEN_BUILD_HOME}" || "${FORBIDDEN_BUILD_HOME}" == "/" ]] || elf_pats+=("${FORBIDDEN_BUILD_HOME}")
[[ -z "${FORBIDDEN_BUILD_REPO}" || "${FORBIDDEN_BUILD_REPO}" == "/" ]] || elf_pats+=("${FORBIDDEN_BUILD_REPO}")
for elf in "${ROOT}"/bin/* "${ROOT}"/lib/*; do
  [[ -f "${elf}" ]] || continue
  for pat in "${elf_pats[@]}"; do
    if strings -n 8 "${elf}" 2>/dev/null | grep -Fq -- "${pat}"; then
      die "binary $(basename "${elf}") contains developer path '${pat}'"
    fi
  done
done

log "running binaries"
ver="$("${ROOT}/bin/zonda" --version)"
log "zonda --version => ${ver}"
if [[ -n "${EXPECTED_VERSION}" && "${ver}" != "zonda ${EXPECTED_VERSION}" ]]; then
  die "version mismatch: expected 'zonda ${EXPECTED_VERSION}', got '${ver}'"
fi
"${ROOT}/bin/zonda" --help >/dev/null || die "zonda --help failed"
"${ROOT}/bin/zondad" --help >/dev/null || die "zondad --help failed"
"${ROOT}/bin/zonda-ui" --help >/dev/null || die "zonda-ui --help failed"

doc_json="$("${ROOT}/bin/zonda" doctor --json)" || die "zonda doctor --json failed"
for key in '"system"' '"compositor"' '"gpu"' '"sound"' '"ffmpeg"' '"whisper"' '"agents"' '"daemon"'; do
  [[ "${doc_json}" == *"${key}"* ]] || die "zonda doctor --json missing key ${key}"
done

rpt="$(mktemp "${TMPDIR:-/tmp}/zonda-doctor-check.XXXXXX.md")"
trap 'rm -f "${rpt}"' EXIT
"${ROOT}/bin/zonda" doctor --report "${rpt}" >/dev/null || die "zonda doctor --report failed"
[[ -s "${rpt}" ]] || die "doctor report is empty"
if [[ -n "${CHECK_USER}" ]] && grep -Fq -- "${CHECK_USER}" "${rpt}"; then
  die "doctor report leaked username '${CHECK_USER}'!"
fi
if [[ -n "${HOME:-}" && "${HOME}" != "/" ]] && grep -Fq -- "${HOME}" "${rpt}"; then
  die "doctor report leaked HOME path!"
fi

log "bundle tree verification passed"
