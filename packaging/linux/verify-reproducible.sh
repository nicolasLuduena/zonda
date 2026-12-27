#!/usr/bin/env bash
# Verifies reproducibility of Zonda Linux release builds by building/staging twice from the same commit
# with identical SOURCE_DATE_EPOCH and comparing every output file byte-for-byte.
#
# Modes:
#   Full mode (default): compiles zondad, zonda_cli, and zonda_ui twice in two clean build stores,
#                        stages both bundles, packs both archives (and AppImages if --runtime is passed),
#                        and diffs every single file.
#   Packaging-only mode (--skip-compile --bin-dir <dir>): stages and packs twice from the same compiled
#                        binaries, proving packaging (stage-bundle.sh + build-appimage.sh) is 100%
#                        bit-for-bit reproducible.
#
# Exit code:
#   0  All compared files are bit-for-bit identical.
#   1  One or more files differed (exact file list and first-byte/ELF-section diagnostics printed).
set -euo pipefail
umask 0022

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"

BIN_DIR="${REPO_ROOT}/out"
RUNTIME_BIN=""
FFMPEG_LICENSE=""
SKIP_COMPILE=0
KEEP_DIR=""
COMPARE_DIR=""
SOURCE_DATE_EPOCH_ARG="${SOURCE_DATE_EPOCH:-}"
MAX_GLIBC=""

usage() {
  cat <<'EOF'
Usage: verify-reproducible.sh [options]
  --skip-compile               Reuse prebuilt binaries from --bin-dir; verify staging, .tar.zst, and AppImage reproducibility
  --compare-dir <dir>          Skip build/stage and compare existing <dir>/pass1 vs <dir>/pass2 trees directly
  --bin-dir <dir>              Prebuilt binary directory (with --skip-compile; default: out)
  --runtime <file>             Optional AppImage type2-runtime binary to also verify AppImage reproducibility
  --ffmpeg-license <file>      Pass through to stage-bundle.sh
  --max-glibc <ver>            Pass through to stage-bundle.sh
  --source-date-epoch <epoch>  Fixed timestamp (default: SOURCE_DATE_EPOCH or git HEAD commit timestamp)
  --keep-dir <dir>             Keep both build outputs in this directory for inspection
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --skip-compile) SKIP_COMPILE=1; shift ;;
    --compare-dir) COMPARE_DIR="$2"; shift 2 ;;
    --bin-dir) BIN_DIR="$2"; shift 2 ;;
    --runtime) RUNTIME_BIN="$2"; shift 2 ;;
    --ffmpeg-license) FFMPEG_LICENSE="$2"; shift 2 ;;
    --max-glibc) MAX_GLIBC="$2"; shift 2 ;;
    --source-date-epoch) SOURCE_DATE_EPOCH_ARG="$2"; shift 2 ;;
    --keep-dir) KEEP_DIR="$2"; shift 2 ;;
    -h|--help) usage; exit 0 ;;
    *) echo "error: unknown argument: $1" >&2; usage >&2; exit 2 ;;
  esac
done

if [[ -n "${COMPARE_DIR}" ]]; then
  WORK_DIR="$(realpath -m "${COMPARE_DIR}")"
  [[ -d "${WORK_DIR}/pass1" && -d "${WORK_DIR}/pass2" ]] \
    || { echo "error: --compare-dir must contain pass1/ and pass2/" >&2; exit 2; }
else
  if [[ -z "${SOURCE_DATE_EPOCH_ARG}" ]]; then
    SOURCE_DATE_EPOCH_ARG="$(git -C "${REPO_ROOT}" log -1 --format=%ct HEAD)"
  fi
  export SOURCE_DATE_EPOCH="${SOURCE_DATE_EPOCH_ARG}"

  if [[ -n "${KEEP_DIR}" ]]; then
    WORK_DIR="$(realpath -m "${KEEP_DIR}")"
    mkdir -p "${WORK_DIR}"
    rm -rf "${WORK_DIR}/pass1" "${WORK_DIR}/pass2" "${WORK_DIR}/pass1.sha256" "${WORK_DIR}/pass2.sha256"
  else
    WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/zonda-repro.XXXXXX")"
    trap 'rm -rf "${WORK_DIR}"' EXIT
  fi
fi

if [[ -z "${COMPARE_DIR}" ]]; then
  VERSION="$(python3 "${REPO_ROOT}/scripts/release-changeset.py" version)"
  echo "Reproducibility check for Zonda ${VERSION} (commit $(git -C "${REPO_ROOT}" rev-parse --short HEAD), SOURCE_DATE_EPOCH=${SOURCE_DATE_EPOCH})"
fi

compile_pass() {
  local pass="$1"
  local out_dir="${WORK_DIR}/pass${pass}/bin"
  local db_dir="${WORK_DIR}/pass${pass}/blood-db"
  mkdir -p "${out_dir}" "${db_dir}"
  echo "=== Pass ${pass}: compiling release binaries in fresh BLOOD_DB ==="
  (
    cd "${REPO_ROOT}"
    BLOOD_DB="${db_dir}" "${REPO_ROOT}/tools/heavy" "${REPO_ROOT}/tools/blood" build --release zondad.main -o "${out_dir}/zondad"
    BLOOD_DB="${db_dir}" "${REPO_ROOT}/tools/heavy" "${REPO_ROOT}/tools/blood" build --release zonda_cli.main -o "${out_dir}/zonda_cli"
    BLOOD_DB="${db_dir}" "${REPO_ROOT}/tools/heavy" "${REPO_ROOT}/tools/blood" build --release zonda_ui.main -o "${out_dir}/zonda_ui"
  )
}

stage_pass() {
  local pass="$1"
  local bins="$2"
  local pdir="${WORK_DIR}/pass${pass}"
  mkdir -p "${pdir}/release"
  local stage_args=(
    --bin-dir "${bins}"
    --stage-dir "${pdir}/stage"
    --expected-version "${VERSION}"
    --source-date-epoch "${SOURCE_DATE_EPOCH}"
    --archive "${pdir}/release/zonda-${VERSION}-linux-x64.tar.zst"
  )
  [[ -z "${MAX_GLIBC}" ]] || stage_args+=(--max-glibc "${MAX_GLIBC}")
  [[ -z "${FFMPEG_LICENSE}" ]] || stage_args+=(--ffmpeg-license "${FFMPEG_LICENSE}")
  "${SCRIPT_DIR}/stage-bundle.sh" "${stage_args[@]}"
  if [[ -n "${RUNTIME_BIN}" ]]; then
    "${SCRIPT_DIR}/build-appimage.sh" \
      --stage-dir "${pdir}/stage" \
      --runtime "${RUNTIME_BIN}" \
      --source-date-epoch "${SOURCE_DATE_EPOCH}" \
      --out "${pdir}/release/Zonda-${VERSION}-x86_64.AppImage"
  fi
}

if [[ -n "${COMPARE_DIR}" ]]; then
  :
elif [[ "${SKIP_COMPILE}" -eq 1 ]]; then
  stage_pass 1 "${BIN_DIR}"
  # Sleep 1s between passes to prove wall-clock time does not affect outputs.
  sleep 1
  stage_pass 2 "${BIN_DIR}"
else
  compile_pass 1
  stage_pass 1 "${WORK_DIR}/pass1/bin"
  sleep 1
  compile_pass 2
  stage_pass 2 "${WORK_DIR}/pass2/bin"
fi

echo "=== Comparing pass 1 vs pass 2 ==="
MANIFEST1="${WORK_DIR}/pass1.sha256"
MANIFEST2="${WORK_DIR}/pass2.sha256"
(cd "${WORK_DIR}/pass1" && find stage release -type f -print0 | LC_ALL=C sort -z | xargs -0 -r sha256sum --) > "${MANIFEST1}"
(cd "${WORK_DIR}/pass2" && find stage release -type f -print0 | LC_ALL=C sort -z | xargs -0 -r sha256sum --) > "${MANIFEST2}"

if diff -u "${MANIFEST1}" "${MANIFEST2}"; then
  echo "REPRODUCIBLE: all staged files and release artifacts are bit-for-bit identical across both builds."
  echo "--- Release artifact SHA-256 checksums ---"
  (cd "${WORK_DIR}/pass1/release" && find . -maxdepth 1 -type f -printf '%f\n' | LC_ALL=C sort | xargs -d '\n' -r sha256sum --)
  exit 0
fi

echo "" >&2
echo "DIFFERENCES DETECTED between pass 1 and pass 2:" >&2
mapfile -t ALL_PATHS < <(
  {
    awk '{sub(/^[^ ]+  /, ""); print}' "${MANIFEST1}"
    awk '{sub(/^[^ ]+  /, ""); print}' "${MANIFEST2}"
  } | LC_ALL=C sort -u
)
for relpath in "${ALL_PATHS[@]}"; do
  hash1="$(awk -v p="${relpath}" '{h=$1; sub(/^[^ ]+  /, ""); if ($0 == p) print h}' "${MANIFEST1}")"
  hash2="$(awk -v p="${relpath}" '{h=$1; sub(/^[^ ]+  /, ""); if ($0 == p) print h}' "${MANIFEST2}")"
  if [[ "${hash1}" != "${hash2}" ]]; then
    f1="${WORK_DIR}/pass1/${relpath}"
    f2="${WORK_DIR}/pass2/${relpath}"
    if [[ -z "${hash1}" ]]; then
      echo "  ONLY IN PASS 2: ${relpath} (${hash2})" >&2
    elif [[ -z "${hash2}" ]]; then
      echo "  ONLY IN PASS 1: ${relpath} (${hash1})" >&2
    else
      s1="$(stat -c '%s' "${f1}")"
      s2="$(stat -c '%s' "${f2}")"
      echo "  DIFF ${relpath}: pass1=${hash1} (${s1}B) vs pass2=${hash2} (${s2}B)" >&2
      first_diff="$(cmp "${f1}" "${f2}" 2>&1 || true)"
      echo "       ${first_diff}" >&2
      if command -v readelf >/dev/null 2>&1 && file "${f1}" 2>/dev/null | grep -q ELF; then
        echo "       ELF build-id / note comparison:" >&2
        diff -u <(readelf -n "${f1}" 2>/dev/null || true) <(readelf -n "${f2}" 2>/dev/null || true) | sed 's/^/         /' >&2 || true
      fi
    fi
  fi
done
exit 1
