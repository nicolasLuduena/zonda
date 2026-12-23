# Zonda Timeline (Blood — Phase 1)

A standalone Phase 1 timeline editor built in Blood. It opens a real Zonda project folder (`zonda.json`), plays the first visible video track with synchronized sound, and saves every cut, trim, undo, and redo directly in the exact Rust Zonda format (`zonda.json` and `.zonda/undo_history.json`).

> **Try it on a copy.** Every edit saves immediately to disk. Make a copy of your project folder before opening it.

## One-command start

From the repository root, copy a Zonda project folder and launch the Blood timeline app:

```bash
cp -a /path/to/your-project /tmp/zonda-trial && (cd blood && tools/blood build timeline.main --release -o out/timeline && ./out/timeline /tmp/zonda-trial)
```

On the first run, `blood/tools/blood` fetches the pinned Blood `0.0.19` toolchain, `wgpu-native`, and HarfBuzz into `${ZONDA_BLOOD_CACHE:-$HOME/.cache/zonda}` automatically. Subsequent builds reuse the cache.

If you have the trial footage project path in `ZONDA_TRIAL_PROJECT`:

```bash
cp -a "$ZONDA_TRIAL_PROJECT" /tmp/zonda-trial && (cd blood && tools/blood build timeline.main --release -o out/timeline && ./out/timeline /tmp/zonda-trial)
```

## Requirements

- **OS / CPU:** x86-64 Linux with AVX2 (`x86-64-v3`)
- **System libraries:** FFmpeg (`libavformat`, `libavcodec`, `libavutil`, `libswscale`, `libswresample`), PipeWire (`libpipewire-0.3`), Wayland/X11 window dev libraries (`wayland-client`, `xcb`, `xcb-randr`, `xkbcommon`, `freetype2`, `harfbuzz`, `fontconfig`)

## Controls

| Action | Input |
|---|---|
| Play / Pause | `Space` |
| Step one frame back / forward | `Left` / `Right` |
| Jump to start / end | `Home` / `End` |
| Scrub / seek | Click or drag the time ruler |
| Select clip | Click a clip |
| Zoom timeline | Mouse wheel on the timeline |
| Scroll timeline | Shift + wheel (or horizontal scroll) |
| Cut (split) clip at playhead | `S` (or toolbar button) |
| Trim clip in / out to playhead | `[` / `]` (or drag either clip edge) |
| Cancel an in-progress edge drag | `Escape` |
| Undo / Redo | `Ctrl+Z` / `Ctrl+Shift+Z` |

Edges snap to frame boundaries, the playhead, and neighbouring clips while dragging. Dragging previews the frame under the edge and commits once on release.

## Useful flags

```bash
blood/out/timeline /tmp/zonda-trial --mute          # mute output while keeping the audio clock
blood/out/timeline /tmp/zonda-trial --no-sound      # wall-clock playback without PipeWire
blood/out/timeline /tmp/zonda-trial --size 1440 900 # initial window size in points
blood/out/timeline /tmp/zonda-trial --selftest      # off-screen scripted edit verification (mutates folder)
blood/out/timeline /tmp/zonda-trial --bench 1200    # 120 Hz refresh timing benchmark (off-screen)
```

## Phase 1 scope & data safety

- **Plays:** the first visible Video track at `1x` playback speed with its embedded audio.
- **Preserves untouched:** static compositions, overlays, captions, explicit audio tracks, transcripts, variables, deliverables, `ext`, and `.zonda/history.db`.
- **Refuses safely:** edits on compositions with shader transitions or caption tracks are refused with an explanation so Blood never writes a project Rust would reject.
- **External edits:** if another tool (such as Rust `zonda` or `zonda-ui`) edits the folder while `timeline` is open, the next edit reloads the folder and warns you instead of overwriting changes.
- **Not yet in Phase 1:** clip move/nudge, ripple delete, media import, new project creation, Time Travel snapshots, export, captions, thumbnails, and waveforms.
