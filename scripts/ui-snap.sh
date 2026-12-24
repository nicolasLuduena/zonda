#!/usr/bin/env bash
# Render the Blood editor headless and save a screenshot plus its element tree, without opening a
# window. Each run uses a throwaway runtime, config and projects directory, and stops the daemon
# it started.
#
#   scripts/ui-snap.sh first
#   scripts/ui-snap.sh flow --flow scripts/ui-flows/new-project-with-deliverables.json --at 2.6
#   scripts/ui-snap.sh es --locale es --flow scripts/ui-flows/brand-copy-history.json --at 2.8
#   scripts/ui-snap.sh poster -- --project ~/ZondaProjects/Poster --layout editor-first
#
# Output: out/ui-snap/<name>/snap.png and out/ui-snap/<name>/tree.json.
# The tree's "warnings" array lists layout overflows; it should be empty.
#
# Options (before an optional `--`; everything after `--` goes to the editor):
#   --flow <file>   JSON tap/type script to play (see scripts/ui-flows/)
#   --at <seconds>  when to take the screenshot (default 0.4; flows need about 2.6 to 2.8)
#   --locale <tag>  en or es (default en)
#   --release       use the optimized build
#   --no-build      skip Blood build
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
if [[ $# -lt 1 || "$1" == -* ]]; then
  sed -n '2,20p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
  exit 2
fi
name=$1
shift

at=0.4
locale=en
flow=
profile=dev
build=1
while [[ $# -gt 0 ]]; do
  case "$1" in
    --flow) flow=$(realpath "$2"); shift 2 ;;
    --at) at=$2; shift 2 ;;
    --locale) locale=$2; shift 2 ;;
    --release) profile=release; shift ;;
    --no-build) build=0; shift ;;
    --) shift; break ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
done

if [[ $profile == release ]]; then
  bin_dir="$root/out/release"
  build_flags=(--release)
else
  bin_dir="$root/out"
  build_flags=()
fi

zondad="$bin_dir/zondad"
zonda_ui="$bin_dir/zonda_ui"

cd "$root"
if [[ $build -eq 1 ]]; then
  mkdir -p "$bin_dir"
  "$root/tools/blood" build "${build_flags[@]}" zondad.main -o "$zondad"
  "$root/tools/blood" build "${build_flags[@]}" zonda_ui.main -o "$zonda_ui"
fi

out="$root/out/ui-snap/$name"
rm -rf "${out:?}"
mkdir -p "$out"

stop_daemon() {
  local info="$out/runtime/daemon.json" pid
  [[ -f $info ]] || return 0
  pid=$(grep -o '"pid":[ ]*[0-9]*' "$info" | grep -o '[0-9]*' | head -n 1 || true)
  [[ -n ${pid:-} ]] && kill "$pid" 2>/dev/null || true
}
trap stop_daemon EXIT

flow_args=()
[[ -n $flow ]] && flow_args=(--script "$flow")

ZONDA_DAEMON_BIN="$zondad" timeout 120 "$zonda_ui" \
  --snap "$out/snap.png" --tree "$out/tree.json" --fps 120 --at "$at" --scale 2 "${flow_args[@]}" -- \
  --runtime-dir "$out/runtime" --config-dir "$out/config" --projects-dir "$out/projects" \
  --locale "$locale" "$@" 2>&1 | tail -5

echo "$out/snap.png"
echo "$out/tree.json"
