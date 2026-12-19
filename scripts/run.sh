#!/usr/bin/env bash
# Build and launch the Zonda editor (zonda-ui) with its daemon (zondad).
#
#   scripts/run.sh                     debug build, opens the editor
#   scripts/run.sh --release           optimized build: use this for smooth 120Hz playback
#   scripts/run.sh --locale es         anything after the optional --release goes to the editor
#   scripts/run.sh --project ~/ZondaProjects/Launch --layout editor-first
#
# Editor options: --locale <en|es>, --project <dir>, --layout <chat-first|editor-first>,
# --deliverable <id>, --composition <id>, --page <n>, --projects-dir <dir>, --runtime-dir <dir>,
# --config-dir <dir>, --chat-profile <name>, --autoplay, --start-time <seconds>, --check-agents
# (headless runs only: also check whether the chat agent can be reached, as a window always does).
#
# The editor starts zondad itself: it looks next to its own binary, so both are built here.
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
profile=debug
cargo_flags=()
if [[ "${1:-}" == "--release" ]]; then
  profile=release
  cargo_flags+=(--release)
  shift
fi

cd "$root"
cargo build "${cargo_flags[@]}" -p zonda-ui -p zondad
exec "$root/target/$profile/zonda-ui" -- "$@"
