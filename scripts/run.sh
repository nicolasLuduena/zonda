#!/usr/bin/env bash
# Build and launch the Zonda Blood editor (zonda_ui) with its Blood daemon (zondad).
#
#   scripts/run.sh                       dev build, replaces any running zondad, opens the editor
#   scripts/run.sh --release             optimized build: use this for smooth 120Hz playback
#   scripts/run.sh --no-build            launch existing binaries without rebuilding
#   scripts/run.sh --keep-daemon         reuse an already-running zondad instead of replacing it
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
# built together into out/ (or out/release/ with --release). Any existing zondad in the target
# runtime dir is stopped before launch (unless --keep-daemon or --daemon-url is passed) so the
# editor always starts the freshly selected binary.
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
profile=dev
build=1
restart_daemon=1
restart_daemon_explicit=0
ui_args=()
runtime_dir=
config_dir=
daemon_url=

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
      restart_daemon_explicit=1
      shift
      ;;
    --keep-daemon)
      restart_daemon=0
      restart_daemon_explicit=1
      shift
      ;;
    --runtime-dir)
      if [[ $# -ge 2 ]]; then
        runtime_dir="$2"
        ui_args+=("$1" "$2")
        shift 2
      else
        ui_args+=("$1")
        shift
      fi
      ;;
    --config-dir)
      if [[ $# -ge 2 ]]; then
        config_dir="$2"
        ui_args+=("$1" "$2")
        shift 2
      else
        ui_args+=("$1")
        shift
      fi
      ;;
    --daemon-url)
      if [[ $# -ge 2 ]]; then
        daemon_url="$2"
        ui_args+=("$1" "$2")
        shift 2
      else
        ui_args+=("$1")
        shift
      fi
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

if [[ -n "$daemon_url" && $restart_daemon_explicit -eq 0 ]]; then
  restart_daemon=0
fi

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
  tmp_zondad="$zondad.new.$$"
  tmp_zonda_ui="$zonda_ui.new.$$"
  trap 'rm -f "$tmp_zondad" "$tmp_zonda_ui"' EXIT
  "$root/tools/blood" build "${build_flags[@]}" zondad.main -o "$tmp_zondad"
  mv -f "$tmp_zondad" "$zondad"
  "$root/tools/blood" build "${build_flags[@]}" zonda_ui.main -o "$tmp_zonda_ui"
  mv -f "$tmp_zonda_ui" "$zonda_ui"
  trap - EXIT
else
  for bin in "$zondad" "$zonda_ui"; do
    [[ -x "$bin" ]] || { echo "run.sh: missing $bin (run without --no-build first)" >&2; exit 1; }
  done
fi

# Resolve runtime dir to match zondad/client discovery (pkg/client/discovery.blood).
if [[ -z "$runtime_dir" ]]; then
  if [[ -n "${ZONDA_RUNTIME_DIR:-}" ]]; then
    runtime_dir="$ZONDA_RUNTIME_DIR"
  elif [[ -n "${XDG_RUNTIME_DIR:-}" ]]; then
    runtime_dir="$XDG_RUNTIME_DIR/zonda"
  elif [[ -n "$config_dir" ]]; then
    runtime_dir="$config_dir"
  elif [[ -n "${ZONDA_CONFIG_DIR:-}" ]]; then
    runtime_dir="$ZONDA_CONFIG_DIR"
  elif [[ -n "${XDG_CONFIG_HOME:-}" ]]; then
    runtime_dir="$XDG_CONFIG_HOME/zonda"
  else
    runtime_dir="${HOME}/.config/zonda"
  fi
fi

is_zondad_pid() {
  local pid="$1"
  if [[ -r "/proc/$pid/comm" ]]; then
    local comm
    comm=$(cat "/proc/$pid/comm" 2>/dev/null || true)
    [[ "$comm" == "zondad" ]] && return 0
  fi
  if [[ -L "/proc/$pid/exe" ]]; then
    local exe base
    exe=$(readlink "/proc/$pid/exe" 2>/dev/null || true)
    exe="${exe% (deleted)}"
    base=$(basename "$exe")
    [[ "$base" == zondad* ]] && return 0
  fi
  if [[ ! -d /proc ]]; then
    local comm
    comm=$(ps -p "$pid" -o comm= 2>/dev/null || true)
    [[ "$(basename "$comm")" == zondad* ]] && return 0
  fi
  return 1
}

daemon_json="$runtime_dir/daemon.json"
if [[ -f "$daemon_json" ]]; then
  daemon_pid=$(grep -o '"pid":[ ]*[0-9]*' "$daemon_json" | grep -o '[0-9]*' | head -n 1 || true)
  if [[ -n "${daemon_pid:-}" ]] && kill -0 "$daemon_pid" 2>/dev/null && is_zondad_pid "$daemon_pid"; then
    if [[ $restart_daemon -eq 1 ]]; then
      echo "run.sh: replacing running zondad (pid $daemon_pid) in $runtime_dir..." >&2
      kill "$daemon_pid" 2>/dev/null || true
      for _ in $(seq 1 60); do
        kill -0 "$daemon_pid" 2>/dev/null || break
        sleep 0.05
      done
      if kill -0 "$daemon_pid" 2>/dev/null; then
        echo "run.sh: zondad (pid $daemon_pid) did not exit after SIGTERM; sending SIGKILL..." >&2
        kill -9 "$daemon_pid" 2>/dev/null || true
        for _ in $(seq 1 20); do
          kill -0 "$daemon_pid" 2>/dev/null || break
          sleep 0.05
        done
      fi
      if [[ -f "$daemon_json" ]]; then
        current_pid=$(grep -o '"pid":[ ]*[0-9]*' "$daemon_json" | grep -o '[0-9]*' | head -n 1 || true)
        if [[ "$current_pid" == "$daemon_pid" ]]; then
          rm -f "$daemon_json"
        fi
      fi
    else
      daemon_exe=$(readlink "/proc/$daemon_pid/exe" 2>/dev/null || true)
      if [[ -n "$daemon_exe" && "$daemon_exe" != "$(readlink -f "$zondad")" ]]; then
        echo "run.sh: note: zondad (pid $daemon_pid) is already running from $daemon_exe" >&2
        echo "run.sh: omit --keep-daemon (or pass --restart-daemon) to replace it with $zondad" >&2
      fi
    fi
  fi
fi

export ZONDA_DAEMON_BIN="$zondad"
exec "$zonda_ui" "${ui_args[@]}"
