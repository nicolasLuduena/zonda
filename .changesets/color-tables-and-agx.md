---
bump: minor
---

Two new color filters for layers and clips: `cube-lut` applies a 3D `.cube` color table (2 to 65 steps a side) from the project's `assets/`, and `agx-tone-map` gives pictures the AgX film look, with exposure, contrast and highlight sliders. Agents apply both with `apply_shader_filter`; `cube-lut` needs the file's path as `lut`. Existing projects look and save as before.
