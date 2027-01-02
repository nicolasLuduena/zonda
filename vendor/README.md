# Vendored code

Nothing in `vendor/` is Zonda's own code.

## `blood/`: the parts of Blood we build from source

`pkg/ui`, `pkg/abi`, `pkg/verify`, `pkg/gpu`, `pkg/color` and `pkg/motion`
(the last three kept here so `vendor/blood/workspace.blood` can test `pkg/ui` standalone, while root
`workspace.blood` omits `vendor/blood/pkg/{color,motion,verify}` and resolves `color`/`motion`/`verify` from
`pkg/vendor/**`) from
[anomalyco/blood](https://github.com/anomalyco/blood), at the commit in `blood.commit`, plus our
changes to its Linux window host. MIT, © Anomaly: `blood/LICENSE`, `blood/THIRD-PARTY-NOTICES.md`.

Left out: ui's `android`, `desktop`, `examples`, `inbox`, `terminal` and `web` packages, abi's
`export_tests`, and the `batches` lists in the manifests, whose paths only work at Blood's own root.

Our changes are what `../tools/vendor-blood diff` prints, and nothing else marks them. They are in
`pkg/ui/linux/` (including `dialog_linux.c` for desktop portal file dialogs, `OpenURI` links and
file reveal via `sd-bus` in `libsystemd`, and MIME-typed clipboard enumeration/reading in
`wayland_linux.c`, `x11_linux.c`, and `shell_linux.c`, with matching macOS/Windows hooks in
`mac/dialog_mac.m` and `win/dialog_win.c`), `pkg/ui/package.blood` (linking `dialog_linux.c`,
`optional=systemd`, and `linux/third_party/lib`), `pkg/ui/ui_icons.h` (two icons stay letters, not emojis),
`pkg/ui/linux_shell_tests.blood` (where our host sends more than upstream's: a key let go, the tilt wheel, drags
on any button, and 72 pt for a notch of the wheel where upstream has 24),
and two new files: `pkg/ui/window/linux_gpu.blood` and `pkg/ui/window/linux_dialog.blood`
(including `Window.clipboard_types` and `Window.clipboard_read_mime`).
Outside the host there are five: `pkg/ui/routing/routes.blood` keeps decorative parts out of the Tab
order, and `pkg/ui/authority/contract.blood`, `pkg/ui/slab/field.blood`, `routing/ephemera.blood` and
`step.blood` let the pointer select in single-line fields (`press_field`, `drag_field`), including
per-cluster visual spans (`GlyphStop.lead`/`trail`/`rtl`) for right-to-left and mixed-direction
hit-testing, double-click word selection, and disjoint selection highlights. The test of that is in
`apps/kit/kit_tests.blood`. And in `step.blood` and `routing/ephemera.blood` Space presses the
control that Tab or a screen reader went to (`tabbed`, `tabbed_press`) before a shortcut of the window with `View.key` gets
it, as Space is for playing. Upstream asks the shortcuts first, and a view can't know what has the focus.
The test is in `apps/zonda_ui/panels/player/panel_tests.blood`. In `pkg/ui/text/edit_core.blood` (`edit_key_on`)
Ctrl+Shift+V (Cmd+Shift+V on macOS) pastes into a single-line field as Ctrl+V does, so a window's shortcut on that chord doesn't
take it from whoever types; the test is in `pkg/ui/text_edit_core_tests.blood`. And in `pkg/ui/slab/memo.blood`
(`append_extras`), zero-length marks whose `value_at` lies within the captured byte slice keep
their relocated `value_at` instead of resetting it to `0`, so `apps/probe` marks survive `col_rev`
memo replay without scanning `Decl.bytes`; the test is in `apps/probe/name_tests.blood`.
Right-to-left and mixed-direction text on Linux and Windows: `pkg/ui/ui_bidi.h` (new, portable UAX #9
mirroring `pkg/ui/tokens/bidi.blood`) and `pkg/ui/linux/bidi_linux.h` (new, Linux font-switch and
multi-scalar emoji LTR sub-run helper) split runs containing RTL or Arabic-number scalars and shape
each visual run with its own direction (and script-covering font on Linux) in `linux/text_linux.c`,
`ui_text_measure` in `linux/wgpu_linux.c`, and DirectWrite `win/text_win.c` (with logical-order line
breaking before L1/L2 in `emit_wrapped`). `pkg/ui/field/offsets.blood` repairs negative Arabic
contextual overshoots while preserving zero-width clusters. Pure LTR/ASCII runs exit on an 8-byte scan.
The tests are `apps/gpu_route/bidi_test.c` and the DirectWrite bidi contract check in `pkg/ui/win_shell_tests.blood`.
The wheel on Linux: a notch is `WHEEL_NOTCH_PT` (`shell_linux.h`) on Wayland and X11. `wayland_linux.c` binds
`wl_seat` up to v8 and counts in `axis_value120`, before v8 in `axis_discrete`, and without either takes 10 axis
units for a notch. Touchpads are as upstream. The test is in `apps/input_check/host_test.c`. A change of the
constant also goes into `kit.wheel_notch_pt`.
Emojis: `pkg/ui/linux/emoji_linux.h` (new) finds them in a text and gets their pictures from the system's
colour font. `text_linux.c` draws them, `ui_text_measure` in `wgpu_linux.c` measures them the same way, and
`glyph_fs` in `shaders.wgsl.inc` colours them. Upstream has none on Linux: its only other font is DejaVu Sans
or Noto Sans, and its glyph atlas has one channel. A picture lies in that same atlas as four planes side by
side, so it takes no more memory. Symbols such as ✓ and ⚠, which Noto Sans lacks, come as letters from the
first installed font that has them: Noto's two symbol fonts, then the others. The test is `apps/gpu_route/emoji_test.c`.
`pkg/ui/linux/third_party` also gained:

- `webgpu/webgpu.h` (BSD-3-Clause, © WebGPU-Native developers) and `webgpu/wgpu.h`
  (MIT or Apache-2.0, © gfx-rs developers), both from wgpu-native v29.0.1.1.
- `presentation-time-*` (MIT, © Collabora and others), generated by `wayland-scanner`.
- `text-input-unstable-v3-*` (MIT, © Intel, Red Hat, Purism, and others), generated by `wayland-scanner`.
- `lib/libwgpu_native.a`, not committed. `../tools/blood` fetches it when it is missing and checks
  its SHA-256 (`../tools/fetch-wgpu`).

### Changing the host

Edit the files here, then run the host's tests from this folder's `blood/`:

    cd blood/vendor/blood && ../../tools/blood test pkg/ui

Those don't cover what we added to the host, so run ours too, from `blood/`:

    tools/blood test gpu_route
    tools/blood test input_check
    tools/blood test dialog_check

Six ui tests of 1,556 fail, with or without our changes:

| Test file | Why |
|---|---|
| `mac_shell_tests` (contracts), `rounded_clip_tests`, `win_shell_tests` (wiring) | They read sources we leave out |
| `engine_layout_tests` (host change) | Expects the Menlo font |
| `mac_shell_tests` (window appearance) | Expects macOS glass |
| `s_tier_layout_tests` (theme-bold) | Expects bold text to be wider than regular; here both are as wide |

The last three are skipped upstream on machines without wgpu-native, which is why its own runs pass.

### Moving to another Blood commit

    blood/tools/vendor-blood update COMMIT

`vendor/blood` and `vendor/blood.commit` must have no uncommitted or untracked changes before
running `update` or `finish`. It merges three ways in a per-worktree folder: the old commit, our
tree, and the new commit. On conflicts it stops and names that folder; resolve and commit there,
then run `blood/tools/vendor-blood finish`. Another `update` is refused while one is pending; run
`blood/tools/vendor-blood abort` to abandon a pending update. After finishing, run the tests above
and rebuild the apps. Do this in a ticket of its own.

**The check before installing:** our patch must be the same after the merge as before it: per file,
the same added and removed lines, mode changes, created and deleted files, and binary contents.
Otherwise nothing is installed, and each difference is printed as one of:

- `lost`: it was in our patch and no longer is. The merge dropped it, or upstream now has the same change.
- `extra`: it was not in our patch and now is. The merge undoes a change of upstream's, or it is a new edit.

Go through the list. Correct and commit the merge, or, if every line is intended, run
`blood/tools/vendor-blood finish --allow-changed-patch`. An update without conflicts is checked too,
and stops if upstream adopted one of our changes. A conflict over a line that we and upstream both
rewrote always needs the flag, because the line our patch replaces is now another one. So does a file
upstream renamed: our lines are `lost` under the old name and `extra` under the new one.

The check ignores positions, so it can't see one of our lines put back in the wrong place in its file,
or a lost line made up for by an identical one elsewhere in that file. The tests have to catch those.

**Ignored files during an update:** `.blood/` folders (build stores of Blood before 0.0.23) and
`pkg/ui/linux/third_party/lib/` (the fetched `libwgpu_native.a` and its `.wgpu.stamp`) survive an
update. Other gitignored files inside `vendor/blood/` (such as editor backups like `*.swp` or `*~`)
do not block an update and are not preserved across it.

**Recovering from an interrupted install:** If `update` or `finish` is killed or runs out of disk
space while installing, the pending merge and your resolution are kept. Re-run
`blood/tools/vendor-blood finish` (with the flag, if you passed it) to restore tracked files and
complete the install, or run `blood/tools/vendor-blood abort` to restore the previous `vendor/blood`
and `vendor/blood.commit` while keeping `.blood/` and `pkg/ui/linux/third_party/lib/`. Until then
`vendor-blood diff` refuses, because `vendor/blood` may be missing or half updated.

## `pkg/vendor/`: Blood's HTTP, HTML, TLS, Markdown, ANSI, image, SQLite, walk, watch, color, lua, audio, motion, noise, SVG, XML and verify packages

`http`, `html`, `tls`, `tls.io`, `schedule`, `md`, `ansi`, `image`, `bsqlite`, `walk`, `watch`, `color`, `lua`, `audio`, `motion`, `noise`, `svg`, `xml` and `verify` come from
[anomalyco/blood](https://github.com/anomalyco/blood) at tag `v0.0.25` (commit `427981f`). They do not
sit in `vendor/blood/` because they must be members of the pure workspace in `pkg/`, and Blood refuses
workspace members outside its folder. The manifests `pkg/workspace.blood` and `workspace.blood` list
them; `../tools/vendor-libs fetch` installs them and `../tools/vendor-libs diff` prints every difference
from upstream apart from the omissions below (no output means they match).

Our packages use `http`, `md`, `image`, `bsqlite`, `watch`, `color` (`apps/render` only, for `.cube` color tables), `lua` (`pkg/code_mode` only, for the sandboxed Code Mode spike), `audio` (`apps/mix`, for bandlimited sinc resampling, BS.1770-4 loudness mastering / 4x true-peak limiting, click repair, and adaptive speech pause segmentation), `motion` and `noise` (`pkg/doc`, for closed-form springs, analytic easing, and deterministic procedural noise), `svg` and `xml` (`pkg/picture` only: `xml` to look through an SVG before anything is drawn, `svg` to draw it), and `verify` (`pkg/orch_store` tests, for differential `verify.compare` model-vs-live equivalence). The others are there because those need them:
`http` needs `html`, `schedule`, `tls` and `tls.io`, `md` needs `ansi` and `html`, and `watch` needs `walk`.
Only `apps/zondad` may use `watch` (`apps/zondad/live`): `pkg/doc` and the other pure packages never look at
the disk by themselves.

**One pin:** the toolchain (`../tools/blood`, `../tools/fetch-toolchain`), `vendor/blood/` and `pkg/vendor/`
(`TAG` and `COMMIT` in `../tools/vendor-libs`) are all at `v0.0.25`, and move together.

Left out: upstream's `*_tests.blood` files; the manifest fields that need them (`test_deps`,
`test_caps`, `batches`, `unloaded`); and the `http/h3`, `http/refusals`, `http/tls`, `image/cabi`,
`bsqlite/cabi`, `bsqlite/oracle`, `watch/cabi`, `watch/refusals`, `audio/sfx` and `audio/tests` directories. `http/h3` needs `quic`'s C
TLS stack, the `cabi` packages export C ABIs, `audio/sfx` is an unused procedural SFX subpackage, `audio/tests` holds test helpers alongside test suites, and the `refusals` ones hold programs that must not compile. The upstream licence files are kept as `pkg/vendor/LICENSE`,
`pkg/vendor/THIRD-PARTY-NOTICES.md` and `pkg/vendor/UNICODE-LICENSE.txt`.

| Package | Licence | Capabilities / other needs |
|---|---|---|
| `http` | MIT, © Anomaly | `.Net`, `.Fs`, `.Process`, `.Clock`, `.Random`, `.Scheduler` |
| `html` | MIT, © Anomaly | none (`caps: []`), pure |
| `tls` | MIT, © Anomaly | `.Fs` in the manifest only, for `TrustStore.system()` via `std.sys.TlsRoots`; no other host call |
| `tls.io` | MIT, © Anomaly | `.Net`, `.Fs` |
| `schedule` | MIT, © Anomaly | `.Clock` for its effectful runners; the rest is pure math |
| `md` | MIT, © Anomaly | none (`caps: []`), pure |
| `ansi` | MIT, © Anomaly | none (`caps: []`), pure |
| `image` | MIT, © Anomaly; VP8/YUV parts follow image-rs 0.24.8 (MIT or Apache-2.0), per `THIRD-PARTY-NOTICES.md` | none (`caps: []`), pure |
| `bsqlite` | MIT, © Anomaly | `.Fs`, `.Clock`, `.Stdio`; pure Blood (`compat/` holds C shim sources not built by the package) |
| `walk` | MIT, © Anomaly | `.Env`, `.Fs`; the libc symbol `getattrlistbulk`, called on macOS only |
| `watch` | MIT, © Anomaly | `.Clock`, `.Env`, `.Fs`; the libc symbols `symlink`, `chmod` and `renameat2` in its manifest. inotify and epoll come from `std.sys` |
| `color` | MIT, © Anomaly | none (`caps: []`), pure, no dependencies |
| `lua` | MIT, © Anomaly | none (`caps: []`), pure, no dependencies (sandboxed Lua 5.1 interpreter) |
| `audio` | MIT, © Anomaly | `.Fs` in the manifest only, for WAV file I/O (`write_wav` / `read_wav_*`); all DSP, resampling, LUFS mastering, true-peak limiting, declick, and speech segmentation are pure Blood with zero FFI and no dependencies |
| `motion` | MIT, © Anomaly | none (`caps: []`), pure, no dependencies (closed-form springs, designer spring tokens, analytic easing, flow combinators) |
| `noise` | MIT, © Anomaly | none (`caps: []`), pure, no dependencies (deterministic seeded value/Perlin/simplex/Worley/fractal/curl/wiggle/periodic noise) |
| `svg` | MIT, © Anomaly | none (`caps: []`), pure. Needs `color` and `xml`. It leaves out what it doesn't draw without a word, so call it through `zonda.picture` |
| `xml` | MIT, © Anomaly | none (`caps: []`), pure. A scanner that expands no entities and opens nothing |
| `verify` | MIT, © Anomaly | none (`caps: []`), pure. Model checking, differential testing (`verify.compare`), and PBT |
