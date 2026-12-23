#!/bin/bash
# Fetches everything the prototype needs into ./.work and builds ./.work/zview. Installs nothing
# system-wide. Safe to run again: finished steps are skipped.
set -euo pipefail
cd "$(dirname "$(readlink -f "$0")")"
HERE=$PWD WORK=$PWD/.work
BLOOD_VERSION=0.0.19
BLOOD_COMMIT=b7f7e95
WGPU_URL=https://github.com/gfx-rs/wgpu-native/releases/download/v29.0.1.1/wgpu-linux-x86_64-release.zip
WGPU_SHA=95a4d90c071005a98d03eab348beaa6b07e16eb00d1dcdb9f8348f75eb97ec5a

die() { echo "setup: $*" >&2; exit 1; }
[ "$(uname -sm)" = "Linux x86_64" ] || die "this prototype only runs on x86-64 Linux, not $(uname -sm)"
grep -qw avx2 /proc/cpuinfo || die "Blood needs a CPU with AVX2 (x86-64-v3)"
missing=
for c in git curl unzip clang pkg-config; do command -v $c >/dev/null || missing+=" $c"; done
if command -v pkg-config >/dev/null; then
  for p in libavformat libavcodec libavutil libswscale libswresample libpipewire-0.3 wayland-client xkbcommon xcb xcb-randr harfbuzz fontconfig freetype2; do
    pkg-config --exists $p || missing+=" $p(dev)"
  done
fi
[ -z "$missing" ] || die "missing:$missing
  Arch:   sudo pacman -S --needed git curl unzip clang lld pkgconf ffmpeg pipewire wayland libxkbcommon libxcb harfbuzz fontconfig freetype2
  Debian: sudo apt install git curl unzip clang lld pkg-config libavformat-dev libavcodec-dev libavutil-dev libswscale-dev libswresample-dev libpipewire-0.3-dev libwayland-dev libxkbcommon-dev libxcb1-dev libxcb-randr0-dev libharfbuzz-dev libfontconfig-dev libfreetype-dev"
mkdir -p "$WORK/bin" "$WORK/home" "$WORK/tmp"

# Finds a real program, not a version manager's shim: shims fail once HOME changes below.
real() {
  local p; [ -x "/usr/bin/$1" ] && { echo "/usr/bin/$1"; return; }
  p=$(command -v "$1") || return 0
  case $p in */mise/shims/*) p=$(mise which "$1" 2>/dev/null) || return 0 ;; esac
  readlink -f "$p"
}
CLANG=$(real clang)
[ -n "$CLANG" ] || die "clang not found"
[ "$("$CLANG" -dumpversion | cut -d. -f1)" -ge 18 ] || die "clang 18 or newer is needed, found $("$CLANG" -dumpversion)"

# Blood links with lld. Use the system's, or the copy that ships with Rust.
LLD=$(real ld.lld)
[ -n "$LLD" ] || LLD=$(ls "$(rustc --print sysroot 2>/dev/null)"/lib/rustlib/x86_64-unknown-linux-gnu/bin/rust-lld 2>/dev/null || true)
[ -n "$LLD" ] || die "no lld found: install your distribution's lld package"
ln -sfn "$LLD" "$WORK/bin/ld.lld"; ln -sfn "$LLD" "$WORK/bin/lld"

if [ ! -f "$WORK/wgpu/lib/libwgpu_native.so" ]; then
  echo "== wgpu-native"
  curl -fsSL --retry 3 -o "$WORK/tmp/wgpu.zip" "$WGPU_URL"
  echo "$WGPU_SHA  $WORK/tmp/wgpu.zip" | sha256sum -c -
  unzip -qo "$WORK/tmp/wgpu.zip" -d "$WORK/wgpu"; rm "$WORK/tmp/wgpu.zip"
fi

if [ ! -f "$WORK/blood/.zview-ready" ]; then
  echo "== Blood source at $BLOOD_COMMIT (a large download)"
  rm -rf "$WORK/blood"
  git clone -q --filter=blob:none --no-checkout https://github.com/anomalyco/blood "$WORK/blood"
  git -C "$WORK/blood" checkout -q "$BLOOD_COMMIT"
  git -C "$WORK/blood" apply --whitespace=nowarn "$HERE/host.patch"
  mkdir -p "$WORK/blood/pkg/ui/linux/third_party/lib"
  cp -r "$WORK/wgpu/include/webgpu" "$WORK/blood/pkg/ui/linux/third_party/"
  cp "$WORK/wgpu/lib/libwgpu_native.so" "$WORK/blood/pkg/ui/linux/third_party/lib/"
  touch "$WORK/blood/.zview-ready"
fi

# Only Blood sees this HOME, so the toolchain stays inside .work.
export HOME=$WORK/home TMPDIR=$WORK/tmp CC=$CLANG PATH="$WORK/bin:$WORK/home/.blood/bin:/usr/bin:/bin"
export BLOOD_CC=$CC
if [ ! -x "$HOME/.blood/bin/blood" ]; then
  echo "== Blood $BLOOD_VERSION toolchain"
  sh "$WORK/blood/tools/install/install.sh" --version $BLOOD_VERSION
fi

echo "== building zview"
mkdir -p "$WORK/blood/apps/zview"
cp "$HERE"/zview/* "$WORK/blood/apps/zview/"
cd "$WORK/blood"
blood build zview.main --release -o "$WORK/zview"
echo "Done. Try: ./run.sh flash-and-beep.mp4"
