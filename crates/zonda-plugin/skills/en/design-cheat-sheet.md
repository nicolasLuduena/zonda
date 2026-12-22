---
id: design-cheat-sheet
name: Design Cheat Sheet
description: Practical visual composition recipes covering grid and margin ratios, font-size-to-padding math, color contrast, hierarchy, card/slide structures, and a mandatory layout diagnostic self-check loop.
version: 0.1.0
locale: en
tags: [design, layout, typography, diagnostics, qa]
---

# Design Cheat Sheet

Apply these concrete visual composition recipes on every static Page and timed video and audio Deliverable so your first draft lands clean, balanced, and legible without clipped text or safe-zone defects.

## 1. Grid & Margin Ratios

- **Outer canvas safe margin (5% minimum)**: Keep every visible Text layer inside the central 90% width and height (at least 5% inset from each canvas edge, e.g., 54px or more on 1080px canvases).
- **Platform Preset safe zones**: When a Platform Preset is active, keep all titles, headlines, labels, and captions strictly inside the 80% `title_safe` rectangle (10% inset on all four sides) and all foreground logos or badges inside the 90% `action_safe` rectangle (5% inset).
- **Spacing grid**: Snap layout spacing to an 8px base grid (8, 16, 24, 32, 48, 64px on 1080p canvases) and maintain consistent vertical gaps so adjacent text bounding boxes never touch or collide.

## 2. Font-Size-to-Padding Math & Typography Hierarchy

- **Three-tier hierarchy**: Keep clear scale contrast between Headline (52-72px bold, max 2-3 short lines), Subheadline (28-36px medium/semibold, ~0.5x headline size), and Body/Meta (20-24px regular, never below 18px on 1080px canvases).
- **Explicit `max_width` and padding math**: Set `max_width` on multi-word Text layers to at most 80% of canvas width (or card inner width minus 2x padding). Keep internal card padding at 0.75x to 1.25x the largest font size inside the card (e.g., 32-48px padding around 36px headings), and keep vertical breathing room between text blocks at least 0.5x line height to prevent overflow.

## 3. Color Contrast & Card/Slide Structures

- **High contrast & Brand Kit discipline**: Pair light text on deep backgrounds or dark ink on light surfaces (target 4.5:1 contrast for body copy and 3:1 for large headlines). Bind palette colors and typography to Brand Kit Variables/Tokens rather than inventing ad-hoc literals.
- **Proven structures**:
  - **Hero Cover Slide**: Full-bleed background visual, centered headline near 38% height, concise subtitle near 56%, and footer badge or CTA near 78%, all inside `title_safe`.
  - **Feature Card**: Centered frame (~76% canvas width) with 40px inner padding, eyebrow tag, bold title, and 2-3 short lines separated by 24px gaps.

## 4. Mandatory Self-Check Loop

Before finishing any visual authoring turn (static Pages or timed video and audio compositions):

1. Use `describe_commands` and `list_plugins` whenever you need specialized media tools, templates, or presets.
2. Run `inspect_layout_diagnostics` (fast, render-free) on every modified static Page (`page_index`) or timed video keyframe (`ticks`).
3. Fix every reported `text_overflow`, `out_of_bounds`, `safe_zone_violation`, `text_shape_collision`, and `font_fallback` finding in a single atomic `dispatch_transaction`. For `font_fallback`, use a bundled family (`Liberation Sans`, `Liberation Serif`, `Liberation Mono`) or call `import_media` with the font file and use the returned `font_family`.
4. Call `render_frame` (which also returns structured `diagnostics` with the PNG) to verify visually and structurally that all overflow and safe-zone defects are resolved before calling `export_start` or replying.
