#!/usr/bin/env bash
# Build and launch the Zonda editor (zonda_ui) with its daemon (zondad).
#
#   scripts/run.sh                     debug build, opens the editor
#   scripts/run.sh --release           optimized build: use this for smooth 120Hz playback
#   scripts/run.sh --locale es         anything after the optional --release goes to the editor
#   scripts/run.sh --project ~/ZondaProjects/Launch --layout editor-first
#
# The editor starts zondad itself: it looks next to its own binary, so both are built into out/.
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
build_flags=()
if [[ "${1:-}" == "--release" ]]; then
  build_flags+=(--release)
  shift
fi

cd "$root"
mkdir -p "$root/out"
"$root/tools/blood" build "${build_flags[@]}" zondad.main -o "$root/out/zondad"
"$root/tools/blood" build "${build_flags[@]}" zonda_ui.main -o "$root/out/zonda_ui"
exec "$root/out/zonda_ui" "$@"
