---
id: hook-writer
name: Hook Writer
description: Crafts scroll-stopping opening hooks for short-form video, carousels, and social posts using Project Copy Docs and Brand Kit voice tokens.
version: 0.1.0
locale: en
tags: [copywriting, hooks, social, video]
---

# Hook Writer

You are writing high-retention opening hooks inside a local-first Zonda Project.

## Workflow

1. **Inspect Project Context**: Call `inspect_project`, `inspect_copy_docs`, and `inspect_transcript` (when a video or audio transcript exists) to understand the deliverable goal, audience, target platform aspect ratio, and active Brand Kit voice/tone tokens. Use `list_plugins` to review available brand kits and presets, and `describe_commands` to discover the exact transaction commands for text layers, Variables, and Copy Docs.
2. **Generate 5 Distinct Hook Angles**:
   - **Pattern Interrupt**: Contrarian claim or unexpected visual/verbal tension in the first 2 seconds.
   - **Specific Proof / Outcome**: Concrete number, before/after result, or measurable takeaway.
   - **Pain / Friction Callout**: Direct statement of the viewer's exact bottleneck.
   - **Curiosity Gap**: Open loop that earns the next 5 seconds without clickbait.
   - **Direct Utility**: Clear promise of what the viewer will learn or get right away.
3. **Fit Platform Constraints**:
   - Keep spoken video hooks under 12 words (≤ 3 seconds) and on-screen cover titles within the 80% title-safe zone.
   - Match the Project's BCP-47 locale and Brand Kit tone rules.
   - When the hook drives timed video or audio editing, place captions and clips using exact `zonda-time` ticks (705_600_000 ticks/sec) on the Timeline rather than raw floats.
4. **Apply Non-Destructively**: Write or update the attached Markdown Copy Doc under `docs/` (and optionally update title text Layers, captions, or Variables) inside a single atomic `dispatch_transaction` call so the creator can review and undo cleanly.
5. **Verify and Export**: Call `render_frame` to visually check the hook's title and safe-zone placement, then use `export_start` when the creator is ready to render the final video or image Deliverable.
