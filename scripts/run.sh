#!/usr/bin/env bash
# Build and launch the Zonda Blood editor (zonda_ui) with its Blood daemon (zondad).
#
#   scripts/run.sh                       dev build, opens the editor (auto-spawns zondad)
#   scripts/run.sh --release             optimized build: use this for smooth 120Hz playback
#   scripts/run.sh --no-build            launch existing binaries without rebuilding
#   scripts/run.sh --restart-daemon      stop any running zondad in the runtime dir before launch
#   scripts/run.sh --locale es           all other options go straight to zonda_ui
#   scripts/run.sh --dev --project ~/ZondaProjects/Launch --layout editor-first
#
# Editor options (run `out/zonda_ui --help` for the full list):
#   --locale <en|es>, --project <dir>, --layout <chat-first|editor-first>,
#   --deliverable <id>, --composition <id>, --page <id>, --projects-dir <dir>,
#   --runtime-dir <dir>, --config-dir <dir>, --chat-profile <name>, --autoplay,
#   --start-time <seconds>, --dev, --trace-dir <dir>, --check-agents.
#
# The editor starts zondad automatically (via ZONDA_DAEMON_BIN / sibling binary), so both are
# built together into out/ (or out/release/ with --release).
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
profile=dev
build=1
restart_daemon=0
ui_args=()
runtime_dir=

while [[ $# -gt 0 ]]; do
  case "$1" in
    --release)
      profile=release
      shift
      ;;
    --no-build)
      build=0
      shift
      ;;
    --restart-daemon)
      restart_daemon=1
      shift
      ;;
    --runtime-dir)
      runtime_dir="${2:-}"
      ui_args+=("$1" "${2:-}")
      shift 2
      ;;
    --)
      shift
      ui_args+=("$@")
      break
      ;;
    *)
      ui_args+=("$1")
      shift
      ;;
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
else
  for bin in "$zondad" "$zonda_ui"; do
    [[ -x "$bin" ]] || { echo "run.sh: missing $bin (run without --no-build first)" >&2; exit 1; }
  done
fi

# Resolve runtime dir to match zondad/client discovery (for optional restart or stale-daemon notice).
if [[ -z "$runtime_dir" ]]; then
  if [[ -n "${ZONDA_RUNTIME_DIR:-}" ]]; then
    runtime_dir="$ZONDA_RUNTIME_DIR"
  elif [[ -n "${XDG_RUNTIME_DIR:-}" ]]; then
    runtime_dir="$XDG_RUNTIME_DIR/zonda"
  else
    runtime_dir="${HOME}/.config/zonda/runtime"
  fi
fi

daemon_json="$runtime_dir/daemon.json"
if [[ -f "$daemon_json" ]]; then
  daemon_pid=$(grep -o '"pid":[ ]*[0-9]*' "$daemon_json" | grep -o '[0-9]*' | head -n 1 || true)
  if [[ -n "${daemon_pid:-}" ]] && kill -0 "$daemon_pid" 2>/dev/null; then
    if [[ $restart_daemon -eq 1 ]]; then
      echo "run.sh: stopping running zondad (pid $daemon_pid) in $runtime_dir..." >&2
      kill "$daemon_pid" 2>/dev/null || true
      for _ in $(seq 1 40); do
        kill -0 "$daemon_pid" 2>/dev/null || break
        sleep 0.05
      done
    else
      daemon_exe=$(readlink -f "/proc/$daemon_pid/exe" 2>/dev/null || true)
      if [[ -n "$daemon_exe" && "$daemon_exe" != "$(readlink -f "$zondad")" ]]; then
        echo "run.sh: note: zondad (pid $daemon_pid) is already running from $daemon_exe" >&2
        echo "run.sh: pass --restart-daemon to replace it with $zondad" >&2
      fi
    fi
  fi
fi

export ZONDA_DAEMON_BIN="$zondad"
exec "$zonda_ui" "${ui_args[@]}"
