# Blood ADR-0001: A pinned Blood commit, and our own patch to its Linux host

- **Status:** Accepted
- **Date:** 2026-12-22

## Context

Zonda needs three things that Blood's Linux window host (`pkg/ui/linux`) lacks: video frames as textures, the time a frame reached the screen (to keep sound in step), and a way to show textures the app drew itself. Upstream does not take outside pull requests, and its `dev` branch gains dozens of commits a day. The compiler we have is the released 0.0.19.

## Decision

- Use the released 0.0.19 toolchain, and take `pkg/ui` from one pinned `dev` commit, `fc0695b`. The hash is in `vendor/blood.commit`.
- Keep our changes as edits to the vendored host: 276 added lines of C and 41 of WGSL, plus unmodified headers from wgpu-native v29.0.1.1 and a generated Wayland protocol. `tools/vendor-blood diff` prints them.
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
- We own the bugs in our lines. Two were found here: the host did not link without wgpu headers, and a window's pixel size read as zero.
