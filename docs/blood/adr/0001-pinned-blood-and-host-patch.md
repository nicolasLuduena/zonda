# Blood ADR-0001: A pinned Blood commit, and our own patch to its Linux host

- **Status:** Accepted
- **Date:** 2026-12-22

## Context

Zonda needs three things that Blood's Linux window host (`pkg/ui/linux`) lacks: video frames as textures, the time a frame reached the screen (to keep sound in step), and a way to show textures the app drew itself. Upstream does not take outside pull requests, and its `dev` branch gains dozens of commits a day. The compiler we have is the released 0.0.19.

## Decision

- Use the released 0.0.19 toolchain, and take `pkg/ui` from one pinned `dev` commit, `fc0695b`. The hash is in `vendor/blood.commit`.
- Keep our changes as edits to the vendored host: our Linux GPU/presentation, complete keyboard/mouse/IME input, and desktop-portal dialog (`pkg/ui/linux/dialog_linux.c`) C/WGSL/Blood patches across `pkg/ui/linux/`, `pkg/ui/window/linux_gpu.blood`, `pkg/ui/window/linux_dialog.blood`, `pkg/ui/package.blood`, and `pkg/ui/linux_shell_tests.blood`, plus unmodified headers from wgpu-native v29.0.1.1 and two generated Wayland protocols (`presentation-time` and `text-input-unstable-v3`). Two small changes are outside the host, for want of another place: decorative parts are not Tab stops (`pkg/ui/routing/routes.blood`), and the pointer selects text in single-line fields (`pkg/ui/slab/field.blood`, `routing/ephemera.blood`, `step.blood`). `tools/vendor-blood diff` prints the exact diff.
- Move the pin on purpose, in a ticket of its own, with `tools/vendor-blood update COMMIT`, then rerun ui's tests, `gpu_route` and the video measurements.
- Link wgpu-native statically. With the shared library, `blood test` starts most test programs without `LD_LIBRARY_PATH` and they die before their first line. The static one needs no path at run time, builds no slower, and adds about 7 MB to a program.

## Rejected

- **The commit the prototype used, `b7f7e95`.** Already 95 commits old; the four conflicts were small (every one kept both sides).
- **Following `dev`.** Any day could break the build or need a newer compiler.
- **Waiting for upstream** (#420, #180). No date, and the canvas can't exist without them.
- **An rpath to the shared library.** Test programs run from a temporary folder, so it would need an absolute path in a committed file.

## Consequences

- Each update can conflict in the files we touch. Moving to `b0327e2`, 68 commits on, merged cleanly and gave the same ui test results.
- A newer pin may use language features 0.0.19 lacks; then the toolchain has to move with it.
- We own the bugs in our lines. A review found several that no ui test covers: a bad texture ended the program, a hidden window's uploads piled up in memory, and a dropped frame spoiled the display clock. `apps/gpu_route/host_test.c` now checks the GPU host calls, and `apps/dialog_check/` checks the desktop portal host against a private D-Bus daemon and fake portal (including stub failure and AddressSanitizer runs). Both live outside `vendor/`, so an update cannot drop them: run them after every update.
