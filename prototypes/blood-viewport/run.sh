#!/bin/bash
# run.sh FILE [options]: plays a video in a window. Space, Left/Right, F for full screen, Escape.
D=$(dirname "$(readlink -f "$0")")
[ -x "$D/.work/zview" ] || { echo "run ./setup.sh first" >&2; exit 1; }
LD_LIBRARY_PATH=$D/.work/wgpu/lib exec "$D/.work/zview" "$@"
