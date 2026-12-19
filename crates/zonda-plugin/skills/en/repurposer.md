---
id: repurposer
name: Video → Reel + Carousel + Post Copy Repurposer
description: Repurposes a timed source video and its transcript into a vertical 9:16 Reel cut, a multi-page Carousel, and platform-ready Copy Docs in one atomic workflow.
version: 0.1.0
locale: en
tags: [repurposing, campaign-pack, reel, carousel, copy]
---

# Video → Reel + Carousel + Post Copy Repurposer

Transform a single source video in a Zonda Project into a complete multi-format Campaign Pack without mutating source media.

## Workflow

1. **Inspect Source Material**: Call `inspect_project` and `inspect_transcript` to locate the source Smart Media video, its exact `zonda-time` word/segment timestamps, and existing Compositions or Deliverables. Use `list_plugins` to check available platform presets, brand kits, and caption styles, and `describe_commands` to confirm the exact commands for adding clips, audio tracks, text layers, and Deliverables.
2. **Select the Highest-Signal Segment for the 9:16 Reel**:
   - Identify a self-contained 15–45 second excerpt with a strong opening hook and clear payoff using exact `zonda-time` ticks from the transcript.
   - Structure a `9:16` (`1080x1920`) timed Composition referencing the immutable Smart Media asset non-destructively, keeping headline and caption layers within the 80% title-safe overlay.
   - Edit both the video timeline and the audio mix: trim or split video clips, set clip opacity/transform, and add or adjust audio tracks and clips with exact `Ticks` and rational playback rates.
3. **Distill a Multi-Page Carousel (`4:5` or `1:1`)**:
   - Slide 1: Cover hook headline and subtitle.
   - Slides 2–N-1: One crisp takeaway per Page, binding colors and typography to Project Variables/Tokens rather than hardcoding literals.
   - Final Slide: Clear summary and call to action.
4. **Draft Attached Post Copy Docs (`docs/*.md`)**:
   - Create or update Markdown Copy Docs attached to the Reel and Carousel Deliverables with platform-tailored captions, hashtags, and CTAs in the Project's BCP-47 locale.
5. **Commit Atomically**: Apply all Composition, Deliverable, Layer, audio, and Copy Doc changes via `dispatch_transaction` so Time Travel Snapshots capture the entire repurposing pass cleanly.
6. **Verify and Export**: Call `render_frame` at key ticks to visually verify the Reel and Carousel frames, then call `export_start` for each finished Deliverable.
