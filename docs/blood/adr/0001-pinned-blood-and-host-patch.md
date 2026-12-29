# Blood ADR-0001: A pinned Blood commit, and our own patch to its Linux host

- **Status:** Accepted
- **Date:** 2026-12-22

## Context

Zonda needs three things that Blood's Linux window host (`pkg/ui/linux`) lacks: video frames as textures, the time a frame reached the screen (to keep sound in step), and a way to show textures the app drew itself. Upstream does not take outside pull requests, and its `dev` branch gains dozens of commits a day.

## Decision

- One pin for all of Blood: the released 0.0.25 toolchain, `vendor/blood/` and `pkg/vendor/` all come from the tag `v0.0.25` (`427981f`). The hash is in `vendor/blood.commit`. Until issue #215 there were two: `pkg/ui` was at the `dev` commit `fc0695b`, which had the host features that we needed before a release did.
- Keep our changes as edits to the vendored host: our Linux GPU/presentation, complete keyboard/mouse/IME input, MIME-typed clipboard reading (`blood_ui_clipboard_types` / `blood_ui_clipboard_read_mime` in `linux/wayland_linux.c`, `linux/x11_linux.c`, `linux/shell_linux.c`, `mac/dialog_mac.m`, `win/dialog_win.c`, and `window/linux_dialog.blood`), and desktop-portal dialog (`pkg/ui/linux/dialog_linux.c`) C/WGSL/Blood patches across `pkg/ui/linux/`, `pkg/ui/win/text_win.c`, `pkg/ui/ui_bidi.h`, `pkg/ui/window/linux_gpu.blood`, `pkg/ui/window/linux_dialog.blood`, `pkg/ui/package.blood`, `pkg/ui/linux_shell_tests.blood`, and `pkg/ui/win_shell_tests.blood`, plus unmodified headers from wgpu-native v29.0.1.1 and two generated Wayland protocols (`presentation-time` and `text-input-unstable-v3`). Five small changes are outside the host, for want of another place: decorative parts are not Tab stops (`pkg/ui/routing/routes.blood`), Space activates focused controls before window shortcuts (`routing/ephemera.blood`, `step.blood`), the pointer selects text in single-line fields including right-to-left and mixed-direction spans (`pkg/ui/authority/contract.blood`, `pkg/ui/slab/field.blood`, `pkg/ui/field/offsets.blood`, `routing/ephemera.blood`, `step.blood`), Ctrl+Shift+V pastes into them as Ctrl+V does (`pkg/ui/text/edit_core.blood`), and zero-length marks with an in-slice byte offset keep their relocated `value_at` across memo replay (`pkg/ui/slab/memo.blood`). Portable `pkg/ui/ui_bidi.h` (and Linux sub-run/emoji helper `pkg/ui/linux/bidi_linux.h`) adds UAX #9 run splitting for mixed-direction shaping and measurement in `linux/text_linux.c`, `linux/wgpu_linux.c`, and `win/text_win.c`. `tools/vendor-blood diff` prints the exact diff.
- Move the pin on purpose, in a ticket of its own, to a released tag: `tools/blood` and `tools/fetch-toolchain`, `tools/vendor-blood update TAG`, and `TAG` and `COMMIT` in `tools/vendor-libs`, then rerun ui's tests, `gpu_route` and the video measurements.
- Link wgpu-native statically. With the shared library, `blood test` starts most test programs without `LD_LIBRARY_PATH` and they die before their first line. The static one needs no path at run time, builds no slower, and adds about 7 MB to a program.

## Rejected

- **The commit the prototype used, `b7f7e95`.** Already 95 commits old; the four conflicts were small (every one kept both sides).
- **Following `dev`.** Any day could break the build or need a newer compiler.
- **Waiting for upstream** (#420, #180). No date, and the canvas can't exist without them.
- **An rpath to the shared library.** Test programs run from a temporary folder, so it would need an absolute path in a committed file.

## Consequences

- Each update can conflict in the files we touch. Moving to `b0327e2`, 68 commits on, merged cleanly and gave the same ui test results.
- Moving from `fc0695b` to `v0.0.23` conflicted in the whole Linux host, because upstream had made several of our changes in its own way (dead keys, pointer modifiers, a lost GPU). We dropped ours where upstream does the same. Moving from `v0.0.23` to `v0.0.25` similarly dropped our duplicate 3-button pointer identity and Windows resource-icon patches once upstream adopted them, added `pkg/gpu` (plus `pkg/color` and `pkg/motion` inside `vendor/blood/` for its standalone test workspace; root `workspace.blood` uses `pkg/vendor/{color,motion}` and `vendor/blood/pkg/gpu`), and rebased our DirectWrite bidi patch onto upstream's ClearType/variable-`opsz`/unlimited-wrap rewrite of `win/text_win.c`.
- We own the bugs in our lines. A review found several that no ui test covers: a bad texture ended the program, a hidden window's uploads piled up in memory, and a dropped frame spoiled the display clock. `apps/gpu_route/host_test.c` now checks the GPU host calls, and `apps/dialog_check/` checks the desktop portal host against a private D-Bus daemon and fake portal (including stub failure and AddressSanitizer runs). Both live outside `vendor/`, so an update cannot drop them: run them after every update.
