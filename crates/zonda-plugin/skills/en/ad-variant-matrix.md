---
id: ad-variant-matrix
name: Ad Variant Matrix
description: Builds structured A/B/C ad test matrices across hooks, CTAs, aspect ratios, and Variables/Tokens using Zonda Deliverables and Copy Docs.
version: 0.1.0
locale: en
tags: [ads, variants, experimentation, performance]
---

# Ad Variant Matrix

Design and generate a clean, testable matrix of creative ad variants inside a Zonda Project.

## Workflow

1. **Inspect Baseline Creative**: Call `inspect_project`, `inspect_deliverable`, and `inspect_copy_docs` to review the base Composition, bound Variables/Tokens, and active Brand Kit constraints. Call `list_plugins` to see usable brand kits, platform presets, and shaders, and `describe_commands` to discover the exact commands for creating Deliverables, layers, video/audio clips, and settings.
2. **Define Controlled Test Axes**:
   - **Axis A — Hook / Value Prop**: 2–3 distinct opening angles (e.g., pain point, proof, speed).
   - **Axis B — Visual Emphasis / CTA**: 2 distinct CTA labels or accent token pairings.
   - **Axis C — Placement Formats**: Required aspect ratios (`9:16`, `4:5`, `1:1`, `16:9`) honoring safe-zone margins.
3. **Parameterize via Variables & Deliverables**:
   - Avoid duplicating hardcoded styles; bind variant text, CTA copy, and palette overrides through Project Variables/Tokens and structured Deliverable definitions.
   - Give every variant a deterministic, human-readable ID and label (e.g., `ad-hook-a-cta-1-4x5`).
   - For video and audio variants, build timed Compositions with exact `Ticks`, then vary clip transforms, playback rate, gain, or shader parameters instead of mutating source media.
4. **Document the Experiment Matrix**:
   - Write a Markdown test matrix table into an attached Copy Doc under `docs/` mapping each variant ID to its hypothesis, hook, CTA, format, and target metric.
5. **Commit Atomically**: Apply all Variable, Composition, Deliverable, and Copy Doc edits via `dispatch_transaction`, then use `render_frame` to visually verify representative variants and `export_start` to render each Deliverable for review.
