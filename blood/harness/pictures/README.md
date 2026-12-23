# Reference pictures from Rust

This directory is the picture oracle for the rebuild (ticket F7). It holds one Rust program,
`zonda-pictures`, that evaluates a Zonda project with the frozen `zonda-doc` and renders it with the
frozen `zonda-render`, answering over a line protocol; a small comparator, `compare`, that checks two
rendered pictures; and the small projects the render tickets compare against.

It has its own Cargo workspace and points at the frozen crates by path. Nothing under `crates/` or
`tests/` changes. It is not a Blood port: later R and D tickets port the pieces these pictures
pin down.

## Run

```
blood/harness/pictures/run              # build, render everything twice, check round-trip and proofs
blood/harness/pictures/run --no-proof   # skip the comparator mutation proofs
blood/harness/pictures/run --regenerate-projects
blood/harness/pictures/compare [options] A B
```

`run` builds `zonda-pictures` and `zonda-compare` in release mode under the shared Cargo lock
(`$ZONDA_BLOOD_CACHE/heavy.lock`), then drives one server process for the whole case set
(`driver.py` uses only the Python 3 standard library). Results go
to `$ZONDA_PICTURES_OUT` (default `~/.cache/zonda/pictures/out`):
`run1/` and `run2/` hold one bundle per case (`scene.json`, `text.json`, `meta.json`, `pixels.rgba`),
and `proof/` holds the comparator's mutation proofs and diff pictures. The build target defaults to
`$ZONDA_PICTURES_TARGET` (`~/.cache/zonda/pictures/target`). No rendered picture is committed.

A bundle can be compared with:

```
blood/harness/pictures/compare --max-delta 2 --diff /tmp/diff.png \
  ~/.cache/zonda/pictures/out/run1/shapes ~/.cache/zonda/pictures/out/run2/shapes
```

`compare` accepts two bundle folders, two `.png` files, or two raw RGBA8 files with `--size WxH`.
It compares `scene.json` bytes exactly, text sizes and line breaks strictly, and pixels per channel
with `--max-delta` (default 2 of 255). It prints one of:

- `identical` (exit 0): every byte and pixel matches.
- `only small differences` (exit 0): scene and text are the same, every pixel channel delta is at
  most `--max-delta`, and it reports how many pixels differ and the largest delta. This is the
  accepted class for tiny antialiasing differences at the edges of letters.
- `different` (exit 1): a pixel exceeds the tolerance, image sizes differ, or scene JSON / text
  size / line breaks differ. `--diff OUT.png` writes a picture with every differing pixel lit.

Pass `--max-delta 0` to make any pixel change a failure.

## Line protocol

The program reads one JSON request per line on standard input and writes one JSON answer per line on
standard output, like `harness/oracle`. Requests are
`{"id":N,"op":"...","args":{...}}`; answers are `{"id":N,"ok":...}`, or
`{"id":N,"err":{"kind":"Doc.MissingReference","message":"..."}}`, or
`{"id":N,"bad_request":"..."}`. One process keeps the wgpu device and renderer alive for a long run
of pictures.

All operations take `"project": "<path to project folder>"`. `eval` and `pages` select the work as:

- `{"composition":"<id>"}` evaluates a composition; `"t"` is an optional integer `zonda-time` tick
  count (default `0`).
- `{"deliverable":"<id>"}` evaluates a deliverable instead, with the same optional `"t"`.
- `"page":N` (optional) selects a static page and returns a `scene`; without it the answer is the
  `frame` form returned by `zonda_doc::eval` / `eval_deliverable_at`.

| Op | Arguments | Answer |
|---|---|---|
| `eval` | selection above | `{"kind":"frame",...}` or `{"kind":"scene",...}` |
| `pages` | `composition` or `deliverable` | `{"scenes":[...]}` for every static page |
| `audio_plan` | `composition` | `eval_audio_plan` as JSON (`zonda-time` ticks, `Rational` `{num,den}`) |
| `text` | selection above, or `scene`/`scene_file` | `{"texts":[...]}` |
| `roundtrip` | `scene` or `scene_file` | the parsed scene re-serialized (proves numbers survive the round trip) |
| `render` | selection above, or `scene`/`scene_file`; `out`; optional `png`; optional `guides` | `{"width","height","format":"rgba8","bytes","sha256","out","png"}` |
| `gpu` | none | adapter `name`, `vendor`, `device`, `driver`, `driver_info`, `backend`, `device_type` |

### Scene JSON is exact and reusable

Evaluated types have no serde impls, so `src/scene_json.rs` mirrors every field of
`EvaluatedScene`, `EvaluatedFrame`, every `EvaluatedLayer` variant (including filters and
transitions), captions, shapes, audio layers and `EvaluatedAudioPlan`. Floats go through serde_json's
`f32` serializer, so they are the shortest decimal that parses back to the same `f32` bits. Ticks are
integers and rationals are `{"num":N,"den":D}`, exactly what `zonda-time` holds.

The `ok` value of an `eval` answer can be saved and passed back as `"scene"` or `"scene_file"` to
`render`, `text` or `roundtrip`; `render` does not require re-evaluating the project to re-render.
`run` checks for every case that `roundtrip` reproduces the scene JSON byte for byte and that
rendering the saved scene JSON gives the same bytes as rendering the project selection.

`render` writes straight RGBA8 (`width*height*4` bytes, row-major, top-to-bottom) using the canonical
headless export path (`Bgra8Unorm`, `srgb_blend = true`, `render_scene_rgba_with_guides` /
`render_frame_rgba_with_guides`). Video layers are decoded with `zonda-media` at the exact
`source_time` in the scene and uploaded as planar YUV420P. A `scene` can also be an inline JSON
object; a `scene_file` can hold either the scene object or a whole answer line with an `ok` field.

`guides` is optional and takes either
`{"safe_zones":{"action_safe":[x,y,w,h],"title_safe":[x,y,w,h]}}` (normalized `[0,1]`) or
`{"rects":[{"x","y","width","height","stroke_px"?,"color"?}, ...]}`. Leaving it out renders no
guides.

### Text sizes and line breaks

`text` answers one entry per `Text` or `Caption` layer in painting order (including text/captions
inside filtered or transition layers):

```json
{"kind":"text","id":"wrap-narrow","context":"layers[0]",
 "width":160.0,"height":96.0,"line_count":4,"glyph_count":92,"language":"en",
 "line_breaks":[0,44,81,115],"lines":["The quick brown fox...", "..."]}
```

`width`, `height`, `line_count`, `glyph_count` and `language` come from the public
`SceneRenderer::shape_text_layer` / `shape_caption_layer` (`TextLayoutMetrics`). Because those do
not expose line text ranges, `src/text_lines.rs` builds the same Parley layout with the same bundled
faces, project fonts and style properties and reads `Line::text_range()`; the server rejects an
answer if its line count differs from the public metrics. `line_breaks` are byte offsets into the
text where each line starts, and `lines` are the line slices without their line terminator. Visual
line breaks are part of the compared text JSON, so a rewrap is `different` even when a test only
looks at pixels (the rendered pixels also change, but the strict text check does not rely on that).

## Projects

All projects use bundled Liberation faces or the small fixture fonts in `tests/fixtures/fonts`, media
from `tests/fixtures`, and tiny PNGs generated by `make_projects`. No project renders PDF, brand kits
or user-made shader packs, which are out of the rebuild scope.

| Project | Size / compositions | What it is for |
|---|---|---|
| `shapes` | static `shapes`, 320x240 | Rect (radius 0, 12, 20), ellipse and line; fill `None`, `Solid` and `LinearGradient` with and without a stroke; rotated/opacity cases. |
| `images` | static `images`, 340x220 | PNG (fixture + generated checker and alpha gradient), JPEG, WebP and BMP fixtures, scaled and overlaid. GIF import is refused by the frozen renderer (see Limits). |
| `transforms` | static `transforms`, 320x240 | Rotated (27.5°, -33.25°, -8.5°), non-uniformly scaled, mirrored and translucent image/shape/text layers; a one-pixel move changes many pixels. |
| `pages` | static `pages`, 3 pages 240x160; deliverable `deliverable` | Three different pages in one composition, all pages selector and deliverable output size. |
| `text-scripts` | static `text-scripts`, 640x460 | Text in Latin/English, Spanish, Greek, Cyrillic and Hebrew, plus symbols; sans-serif, serif, monospace; weights 400 and 700; all five alignments; explicit `\n` and `\r\n`. |
| `text-wrap` | static `text-wrap`, 520x470 | Wrapping cases with different `max_width`, a long word, blank lines and left/center/right/start alignment: the line-break projects. |
| `project-font` | static `project-font`, 300x140 | Imported fixture fonts (`Zonda Fixture Block`, `Zonda Fixture Slab`) copied into the project, proving project font loading and line layout. |
| `captions` | timed `karaoke`, `word-highlight`, `pop`; 480x270, 3s | The three animated caption modes with transcript words at exact ticks, background pills, outlines, shadows and scale curves; evaluated at active/upcoming/spoken words. |
| `effects-filters` | static `filters`, 320x240 | Built-in `color-grade` and `vignette` WGSL filters on a layer, plus a chained two-filter layer. |
| `effects-transitions` | timed `crossfade`, `wipe`; 256x192, 2s | Built-in `crossfade` and `wipe-horizontal` clip-to-clip transitions between two image clips overlapping from 500ms to 1500ms. |
| `guides` | static `guides`, 180x320 | Small composition for rendering with no guides, safe-zone guides and custom guide rectangles. |
| `video` | timed `quads`, `bt709`; 320x240 / 256x192, ~1s | H.264 `media_quads.mp4` with a timed shape overlay, and `v1_bt709_quads.mp4` with a `color-grade` clip filter; decoded frame times 0, 400 and 800ms / 200ms. |
| `audio` | timed `mix`, 128x72, ~1s | `eval_audio_plan`: a video-attached optional audio span, an explicit audio clip with track/clip gains, and a muted track that must be skipped. |

`harness/pictures/run --regenerate-projects` rebuilds the project folders with
`src/bin/make_projects.rs`. It imports fixture media into each project's `assets/`, generates small
PNG images, and reads the four built-in WGSL shaders from the frozen
`crates/zonda-plugin/src/builtin.rs` so the inline shader assets stay byte-identical to the builtin
pack.

## GPU, driver and software Vulkan

The pictures in `run` output were made on **AMD Radeon Graphics (RADV RENOIR)**, `lspci` Cezanne
[Radeon Vega Series / Radeon Vega Mobile Series], with Mesa 26.2.5-arch1.1 (`radv`, Vulkan backend,
Linux 7.2.15-1-omarchy; Mesa 26.2.5-1, Vulkan loader 1.4.363, radeon ICD API 1.4.354). The exact
`gpu` op answer is:

```json
{"name":"AMD Radeon Graphics (RADV RENOIR)","vendor":4098,"device":5688,"driver":"radv","driver_info":"Mesa 26.2.5-arch1.1","backend":"Vulkan","device_type":"IntegratedGpu"}
```

On that GPU a second process gives the same bytes for all 29 cases (118 files), every saved scene
JSON re-renders byte-identically, and `compare --max-delta 0` says `identical` for every run1/run2
bundle. This is one machine and one driver, not a guarantee across GPUs.

A **software Vulkan** driver (Chromium's bundled SwiftShader, selected with `VK_ICD_FILENAMES`) is
not the same bytes. It reports:

```json
{"name":"SwiftShader Device (Subzero)","vendor":6880,"device":49374,"driver":"SwiftShader driver","driver_info":"","backend":"Vulkan","device_type":"Cpu"}
```

SwiftShader passes the same 29-case determinism, scene round-trip, text size/line-break and
number-round-trip checks on its own, and text line breaks and sizes are identical to the hardware
run, but comparing its `run1` against the hardware `run1` gives 1 `identical`, 22 `only small
differences` (largest channel delta 1 or 2 of 255) and 6 `different`:

| Case | Different pixels (hardware vs software) | Largest delta |
|---|---:|---:|
| `shapes` | 1715 of 76800 | 9/255 |
| `transforms` | 2965 of 76800 | 157/255 |
| `pages-p0`, `pages-deliverable-p0`, `pages-deliverable-frame` | 649 of 38400 each | 209/255 |
| `pages-p2` | 844 of 38400 | 4/255 |

`project-font` was identical. All text projects (`text-scripts`, `text-wrap`, `project-font`),
captions, video, guides, images and effects filters were within 2/255 (`pages-p1` was 160 pixels,
1/255). So the software driver gives the same text metrics and line breaks, and tiny (1-2/255)
pixel differences on most pictures, but not the same bytes on shape/geometry edges.

## Proof that compare can fail

`run` includes three mutation proofs (output under `$ZONDA_PICTURES_OUT/proof/`):

1. **One pixel.** Changing one channel of one pixel:
   - by `+1` gives `only small differences`, reports `1 of N pixels differ, largest channel delta
     1/255`, and exits 0; the same files with `--max-delta 0` give `different` (exit 1).
   - by a large delta gives `different`, exits 1, and writes `one-pixel-diff.png`.
2. **Move a layer by one pixel.** Take the `transforms` scene, change the image layer's `x` from
   `120.0` to `121.0`, render the moved scene, and compare only the changed `pixels.rgba` against
   the base bundle. It reports `different` (exit 1) with the differing pixel count and largest
   delta, and writes `moved-layer-diff.png`.
3. **Change a line break.** Take the `text-wrap` scene, narrow `wrap-narrow`'s `max_width` from
   `160.0` to `95.0`, recompute its text report, and replace only `text.json` in a copy of the
   bundle. The rendered pixels and scene JSON are untouched, yet `compare` reports `different`
   (exit 1), names `text text wrap-narrow` and prints the old and new line breaks.

The hardware run printed:

- `proof one-pixel-small`: `only small differences`; `pixels: 1 of 76800 differ, largest channel
  delta 1/255 (tolerance 2/255)`; with `--max-delta 0`: `different` (exit 1). Its diff picture
  `one-pixel-small-diff.png` is written too.
- `proof one-pixel-big` (red channel +128): `different` (exit 1); `pixels: 1 of 76800 differ,
  largest channel delta 128/255`; `one-pixel-diff.png` written.
- `proof move-layer-one-pixel`: `different` (exit 1); `pixels: 1486 of 76800 differ, largest channel
  delta 157/255` (software: 1484 pixels); `moved-layer-diff.png` written.
- `proof change-line-break`: `different` (exit 1) with `0 of 244400` pixels differing:
  `text text wrap-narrow (0) line breaks differ: breaks [0, 16, 31, 50, 67, 77] lines [...] ->
  breaks [0, 10, 20, 26, 35, 44, 50, 56, 67, 77] lines [...]`; size `158.98438x138 ->
  91.18164x230`, `6 lines/85 glyphs/en -> 10 lines/85 glyphs/en`.

The diff PNGs use a lit grey level (64..255) for every pixel whose channel delta is non-zero, on a
black background, at the same size as the compared pictures.

## Limits

- GIF: `zonda-doc::import_image_copy` accepts `tests/fixtures/image_quad.gif`, but the frozen
  `zonda-render` cannot rasterize it: `image` is built without the `gif` feature and
  `decode_image_bytes_bounded` only decodes PNG, JPEG, WebP and BMP. No reference picture for a
  GIF layer exists in the Rust oracle; reported for the R2 ticket.
- Audio is evaluated as `eval_audio_plan` JSON only; sound is not mixed or rendered here (M tickets).
- `render` uses the canonical `Bgra8Unorm` export target. Other `zonda-render` formats are tested by
  its own Rust tests and later R tickets, not by this harness.
- User-made shader packs, brand kits and PDF export are outside the rebuild, so no projects use
  them. Built-in shader effects are included.
- The frozen Rust crates are not modified; any mismatch between this reference and Blood is for the
  porting ticket to fix.
