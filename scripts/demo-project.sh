#!/usr/bin/env bash
# Create the "Zonda Showcase" demo Project: a carousel, a reel and a poster with Smart Media,
# Copy Docs, a transcript, a Brand Kit, Platform Presets, Time Travel Snapshots and undo history,
# so every part of the editor has something real in it. Prints the Project path on stdout
# (progress goes to stderr).
#
#   scripts/demo-project.sh                     creates ~/ZondaProjects/Zonda Showcase
#   scripts/demo-project.sh --force             replaces it if it already exists
#   scripts/run.sh --project "$(scripts/demo-project.sh)"
#
# Options:
#   --projects-dir <dir>  projects root (default: $ZONDA_PROJECTS_DIR, else ~/ZondaProjects)
#   --config-dir <dir>    config directory holding the Recent registry (default: as the zonda CLI)
#   --runtime-dir <dir>   runtime directory where zondad is discovered (default: as the zonda CLI)
#   --force               remove an existing "Zonda Showcase" folder first; nothing else is removed
#   --no-build            skip cargo build
#
# The Project is authored through zondad, like the editor does it. If zondad is already running
# (the editor is open) the script goes through that daemon and leaves it running; otherwise it
# starts one and stops it at the end. An open editor does not refresh its Recent list by itself:
# the script says what to do when it finishes.
#
# Media is generated with ffmpeg (libx264 + aac) when it is on PATH. Without it the script falls
# back to the small fixtures in tests/fixtures/ and says so.
#
# Writes only inside the Project folder, plus the Recent registry that `zonda project new` updates.
set -euo pipefail

name="Zonda Showcase"
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)

say() { printf '%s\n' "$*" >&2; }
die() { say "error: $*"; exit 1; }
absolute() { case "$1" in /*) printf '%s\n' "$1" ;; *) printf '%s\n' "$PWD/$1" ;; esac; }

projects_dir=
dir_opts=()
force=0
build=1
while [[ $# -gt 0 ]]; do
  case "$1" in
    --projects-dir | --config-dir | --runtime-dir)
      [[ $# -ge 2 ]] || die "$1 needs a directory"
      value=$(absolute "$2")
      dir_opts+=("$1" "$value")
      [[ $1 == --projects-dir ]] && projects_dir=$value
      shift 2
      ;;
    --force) force=1; shift ;;
    --no-build) build=0; shift ;;
    -h | --help) sed -n '2,26p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) die "unknown option: $1 (see --help)" ;;
  esac
done

if [[ -z $projects_dir ]]; then
  projects_dir=${ZONDA_PROJECTS_DIR:-$HOME/ZondaProjects}
fi
target="$projects_dir/$name"

# Decide about an existing folder before spending time on a build.
if [[ -e $target || -L $target ]]; then
  if [[ $force -eq 0 ]]; then
    die "$target already exists. Pass --force to replace it (only that folder is removed)."
  fi
  if [[ -L $target || ! -d $target ]]; then
    die "$target is not a plain directory; not removing it."
  fi
  if [[ ! -f $target/zonda.json && -n $(ls -A "$target") ]]; then
    die "$target has no zonda.json, so it does not look like a Zonda Project; not removing it."
  fi
fi

cd "$root"
if [[ $build -eq 1 ]]; then
  say "Building zonda, zondad and the demo_project example..."
  cargo build -p zonda -p zondad --bins --example demo_project >&2
fi
zonda="$root/target/debug/zonda"
zondad="$root/target/debug/zondad"
author="$root/target/debug/examples/demo_project"
for bin in "$zonda" "$zondad" "$author"; do
  [[ -x $bin ]] || die "$bin is missing; run without --no-build."
done
# The example lives in target/debug/examples/, where zondad is not a sibling.
export ZONDA_DAEMON_BIN=${ZONDA_DAEMON_BIN:-$zondad}

zonda_cli() { "$zonda" ${dir_opts[@]+"${dir_opts[@]}"} "$@"; }

# Is a daemon already running on this runtime directory, and is it the build we just made?
daemon_running=0
daemon_pid=
daemon_differs=0
if status=$(zonda_cli daemon status 2>/dev/null); then
  daemon_running=1
  daemon_pid=$(sed -n 's/.*pid=\([0-9][0-9]*\).*/\1/p' <<<"$status")
  if [[ -n $daemon_pid && -e /proc/$daemon_pid/exe ]]; then
    daemon_exe=$(readlink "/proc/$daemon_pid/exe" || true)
    if [[ $daemon_exe == *" (deleted)" ]] || ! cmp -s "$daemon_exe" "$zondad"; then
      daemon_differs=1
    fi
  fi
  say "zondad is already running (pid ${daemon_pid:-unknown}); creating the Project through it."
  if [[ $daemon_differs -eq 1 ]]; then
    say "  It was started from a different build than $zondad."
  fi
else
  say "zondad is not running; starting one for this run."
fi

daemon_stop_cmd=$(printf '%q ' "$zonda" ${dir_opts[@]+"${dir_opts[@]}"} daemon stop)

# The health probe cannot tell an old zondad from a new one (the protocol version has never
# changed), so ask the running daemon whether it knows the routes the generator calls before
# anything is created or removed.
if [[ $daemon_running -eq 1 ]]; then
  check=0
  "$author" ${dir_opts[@]+"${dir_opts[@]}"} --check-daemon || check=$?
  if [[ $check -eq 3 ]]; then
    say "error: the running zondad (pid ${daemon_pid:-unknown}) is too old for this checkout."
    say "  Nothing was created or removed. To fix it:"
    say "    1. Close the editor."
    say "    2. $daemon_stop_cmd"
    say "    3. Rerun this script, then start the editor again with scripts/run.sh."
    exit 1
  elif [[ $check -ne 0 ]]; then
    die "could not query the running zondad (pid ${daemon_pid:-unknown}); nothing was created or removed."
  fi
fi

project=
stage=
finished=0
cleanup() {
  local code=$?
  if [[ -n $stage && -d $stage ]]; then
    rm -rf "$stage"
    rmdir "$project/.zonda/cache" 2>/dev/null || true
  fi
  # Stop the daemon only if this run started it.
  if [[ $daemon_running -eq 0 ]]; then
    zonda_cli daemon stop >/dev/null 2>&1 || true
  fi
  if [[ $finished -eq 0 && $code -ne 0 ]]; then
    if [[ -n $project ]]; then
      say "The Project at $project is incomplete; rerun with --force."
    fi
    if [[ $daemon_running -eq 1 ]]; then
      say "The running zondad (pid ${daemon_pid:-unknown}) may be older than this checkout. If so:"
      say "  close the editor, run"
      say "    $daemon_stop_cmd"
      say "  and rerun this script with --force."
    fi
  fi
  exit "$code"
}
trap cleanup EXIT

if [[ -d $target ]]; then
  say "Removing existing $target"
  rm -rf "${target:?}"
fi

created=$(zonda_cli project new "$name")
project=${created#* at }
[[ -f $project/zonda.json ]] || die "unexpected output from zonda project new: $created"
say "Created empty Project at $project"

# Generated sources are staged inside the Project and removed after Smart Media Import has
# copied them into assets/.
stage="$project/.zonda/cache/showcase-src"
mkdir -p "$stage"

generate_media() {
  local out=$1
  local ff=(ffmpeg -hide_banner -loglevel error -nostdin -y)
  # Zonda Studio Ember palette: background, surface, primary, accent, secondary.
  local bg=0x0F1419 surface=0x1A222C primary=0xE62D3A accent=0xF4A261 secondary=0x1D3557

  # Voiceover stand-in: one tone pulse per word on a 400 ms grid (300 ms on, 100 ms off) from
  # 0.4 s to 8.7 s, silent in the grid slots between phrases. The transcript in
  # crates/zondad/examples/demo_project.rs (VOICEOVER_PHRASES) uses the same grid.
  local voice="0.30*(sin(2*PI*196*t)+0.5*sin(2*PI*392*t)+0.25*sin(2*PI*588*t))"
  voice+="*lt(mod(t\,0.4)\,0.3)*sin(PI*mod(t\,0.4)/0.3)*between(t\,0.4\,8.7)"
  voice+="*(1-between(t\,2.4\,2.79))*(1-between(t\,4.4\,4.79))*(1-between(t\,6.8\,7.19))"

  # Reel footage: three 3 s shots of slowly rotating gradients, 720x1280 at 30 fps. Codec
  # parameters match tests/fixtures/p5_av_sample.mp4: H.264 Constrained Baseline yuv420p without
  # B-frames, AAC-LC mono 44.1 kHz.
  local shot="s=720x1280:r=30:d=3:n=3:x0=0:y0=0:x1=720:y1=1280:speed=0.012"
  "${ff[@]}" \
    -f lavfi -i "gradients=$shot:c0=$secondary:c1=$primary:c2=$bg:seed=11" \
    -f lavfi -i "gradients=$shot:c0=$primary:c1=$accent:c2=$secondary:seed=23" \
    -f lavfi -i "gradients=$shot:c0=$bg:c1=$secondary:c2=$accent:seed=37" \
    -f lavfi -i "aevalsrc=$voice:s=44100:d=9" \
    -filter_complex "[0:v][1:v][2:v]concat=n=3:v=1:a=0,vignette=PI/5,format=yuv420p[v]" \
    -map "[v]" -map 3:a -t 9 \
    -c:v libx264 -profile:v baseline -pix_fmt yuv420p -bf 0 -g 30 -r 30 -crf 24 -preset veryfast \
    -c:a aac -ar 44100 -ac 1 -b:a 96k -movflags +faststart "$out/reel-footage.mp4" || return 1

  # Music bed: a soft A major pad with a slow swell, audio only.
  local pad="0.10*(sin(2*PI*110*t)+sin(2*PI*164.81*t)+sin(2*PI*220*t)+0.6*sin(2*PI*277.18*t))"
  pad+="*(0.75+0.25*sin(2*PI*0.5*t))"
  "${ff[@]}" -f lavfi -i "aevalsrc=$pad:s=44100:d=9" \
    -af "afade=t=in:d=0.6,afade=t=out:st=8.2:d=0.8" \
    -c:a aac -ar 44100 -ac 1 -b:a 96k "$out/music-bed.m4a" || return 1

  # Carousel cover background, 4:5.
  "${ff[@]}" -f lavfi \
    -i "gradients=s=1080x1350:n=3:c0=$secondary:c1=$primary:c2=$accent:x0=0:y0=0:x1=1080:y1=1350:seed=5" \
    -vf "vignette=PI/4.5" -frames:v 1 "$out/hero-gradient.png" || return 1

  # Carousel inner-slide background, 4:5: grid on the surface color with primary and accent rules.
  "${ff[@]}" -f lavfi -i "color=c=$surface:s=1080x1350" \
    -vf "drawgrid=w=90:h=90:t=2:c=$secondary@0.9,drawbox=x=0:y=0:w=1080:h=18:c=$primary:t=fill,drawbox=x=0:y=1332:w=1080:h=18:c=$accent:t=fill,vignette=PI/5" \
    -frames:v 1 "$out/pattern-grid.png" || return 1

  # Poster background, 1:1.
  "${ff[@]}" -f lavfi \
    -i "gradients=s=1080x1080:n=3:c0=$accent:c1=$primary:c2=$secondary:x0=1080:y0=0:x1=0:y1=1080:seed=9" \
    -vf "vignette=PI/3.8" -frames:v 1 "$out/poster-sunset.png" || return 1

  # Brand mark with alpha: a primary disc inside an accent ring.
  local r="hypot(X-256\,Y-256)"
  "${ff[@]}" -f lavfi -i "color=c=black:s=512x512,format=rgba" \
    -vf "geq=r='if(lte($r\,150)\,230\,244)':g='if(lte($r\,150)\,45\,162)':b='if(lte($r\,150)\,58\,97)':a='255*clip(244-$r\,0\,1)*(1-between($r\,150\,182))'" \
    -frames:v 1 "$out/brand-mark.png" || return 1

  # Caption backdrop with alpha: a translucent bar with an accent edge.
  "${ff[@]}" -f lavfi -i "color=c=$bg@0.84:s=1080x220,format=rgba" \
    -vf "drawbox=x=0:y=0:w=16:h=220:c=$accent@1:t=fill:replace=1" \
    -frames:v 1 "$out/caption-backdrop.png" || return 1
}

media_args=()
use_fixtures() {
  media_args=(
    --video "$root/tests/fixtures/p5_av_sample.mp4"
    --still "$root/tests/fixtures/a2_sample_quad.png"
  )
}

if ! command -v ffmpeg >/dev/null 2>&1; then
  say "ffmpeg is not on PATH: falling back to the small fixtures in tests/fixtures/"
  say "  (a 64x64 one-second clip and a 32x32 still, no separate music file)."
  use_fixtures
elif ! encoders=$(ffmpeg -hide_banner -encoders 2>/dev/null) ||
  ! grep -q ' libx264 ' <<<"$encoders" || ! grep -q ' aac ' <<<"$encoders"; then
  say "ffmpeg lacks the libx264 or aac encoder: falling back to the fixtures in tests/fixtures/."
  use_fixtures
else
  say "Generating media with ffmpeg..."
  if generate_media "$stage"; then
    media_args=(
      --video "$stage/reel-footage.mp4"
      --music "$stage/music-bed.m4a"
      --hero "$stage/hero-gradient.png"
      --pattern "$stage/pattern-grid.png"
      --poster "$stage/poster-sunset.png"
      --mark "$stage/brand-mark.png"
      --backdrop "$stage/caption-backdrop.png"
    )
  else
    say "ffmpeg could not generate the media (its error is above):"
    say "  falling back to the small fixtures in tests/fixtures/."
    use_fixtures
  fi
fi

say "Authoring the Project through zondad..."
"$author" ${dir_opts[@]+"${dir_opts[@]}"} --project "$project" "${media_args[@]}" >/dev/null

finished=1
say ""
say "Zonda Showcase is ready."
if [[ $daemon_running -eq 1 ]]; then
  say "zondad (pid ${daemon_pid:-unknown}) was already running and was left running."
  say "  An editor that is already open does not refresh its Recent list on its own. Either"
  say "  restart the editor (the Project is then first in Recent), or paste"
  say "    $project"
  say "  into \"Local project folder path...\" in its project switcher and press Open Folder."
  if [[ $daemon_differs -eq 1 ]]; then
    say "  That zondad was started from a different build than this checkout. It accepted"
    say "  every request; if the editor still shows anything odd, close it and run"
    say "    $daemon_stop_cmd"
    say "  before starting it again with scripts/run.sh."
  fi
else
  say "Open it with:"
  say "  scripts/run.sh --project \"$project\""
fi
printf '%s\n' "$project"
