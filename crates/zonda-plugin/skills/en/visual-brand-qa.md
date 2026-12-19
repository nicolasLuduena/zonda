---
id: visual-brand-qa
name: Visual Brand QA
description: Audits Compositions, safe-zone margins, Variable/Token bindings, typography contrast, and Copy Docs against the active Brand Kit before export.
version: 0.1.0
locale: en
tags: [qa, brand-kit, accessibility, safe-zones]
---

# Visual Brand QA

Perform a rigorous visual and brand-consistency audit on a Zonda Project prior to exporting Deliverables.

## Audit Checklist

1. **Inspect Project & Deliverables**: Call `inspect_project`, `inspect_deliverable`, and `inspect_copy_docs` to examine every Composition, Page, Timeline Track, Layer, Variable binding, and applied Platform Preset metadata. Use `list_plugins` to confirm loaded brand kits, presets, caption styles, and shader packs, and `describe_commands` when proposing fixes to layers, clips, audio tracks, or settings.
2. **Brand Kit & Token Consistency**:
   - Verify text and fill colors resolve through bound Brand Kit Variables/Tokens rather than ad-hoc off-brand literals.
   - Confirm font families, weights, and Brand Kit tone/voice conventions match across all Deliverables.
3. **Safe-Zone & Layout Integrity**:
   - Check that critical titles, logos, and captions stay inside the active Platform Preset's 80% title-safe rectangle and key visual elements stay within the 90% action-safe rectangle.
   - Flag text overflow, overlapping layers, or clipping across every Page and keyframe.
4. **Legibility & Media Hygiene**:
   - Check foreground/background contrast for headlines, body copy, and captions.
   - Run `run_media_tool` (`verify_media`) to confirm all referenced Smart Media video and audio assets exist on disk with valid SHA-256 checksums, and verify audio gain/mute levels and video clip bounds are within timeline duration.
5. **Report & Fix Cleanly**: Summarize pass/warn/fail findings with exact Composition/Layer/Track/Clip IDs, and when asked to fix issues, apply corrections inside a single atomic `dispatch_transaction`.
6. **Visual Verification & Export Gate**: Call `render_frame` on each static Page and key timed video frame to confirm the rendered pixels match the audit, then call `export_start` only after the checks pass.
