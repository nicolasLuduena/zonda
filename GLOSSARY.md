# Zonda Domain Glossary

Canonical vocabulary for Zonda. Use these terms consistently across issues, specs, ADRs, code, and tests. Refine and expand via `/domain-modeling` as architecture decisions settle.

## Project

A local workspace folder on disk (defaulting to `~/ZondaProjects/<name>`, or any user-selected directory via Hybrid Projects) that holds a Zonda creative workspace. Every Project distinguishes two distinct paths:

- **`zonda.json`**: the canonical, human-readable, Git-friendly project document file owned by `zonda-doc` (Deliverables, Compositions, Layers, Variables, Template Slots/Variants, and namespaced `ext` metadata).
- **`.zonda/`**: the gitignored local internals directory holding regenerable and machine-local state (`history.db` SQLite snapshots, `chats/` ACP threads, `proxies/`, and `cache/`). Never refer to `zonda.json` as "`.zonda` JSON".

Alongside those, a Project folder contains `docs/` (attached Markdown Copy Docs), `assets/` (imported media, transcripts, and AI outputs), `exports/` (rendered outputs), and optional project-local `plugins/`.

## Scratch project

A real **Project** created without a naming step in a temporary folder (`$XDG_DATA_HOME/zonda/scratch/<id>/`, falling back to `~/.local/share/zonda/scratch/<id>/`, or `<config_dir>/scratch/<id>/` under an explicit config-dir override) and marked `temporary` in `projects.json`. Chats, Deliverables, Smart Media, Undo/Redo, Time Travel Snapshots, and export all work identically to a normal Project. Its title automatically follows its first chat without adding an undo step until the user types a name. Leaving an untouched scratch project from the UI removes it silently; leaving a used one asks whether to **Keep** (moving it safely to the user's Projects folder as a normal Project), **Discard** (stopping any running agent, exports, and media jobs immediately and moving it to Zonda trash), or **Decide later** (keeping it listed as `Temporary`). Closing the app and agent-initiated `switch_project` never ask and never discard.

## Deliverable

A concrete exportable output unit inside a Project (for example, a still graphic, multi-page carousel, video cut, or locale variant inside a Campaign Pack) that binds a target output format, dimensions, locale, attached Copy Docs, or Platform Preset to one or more Compositions.

## Composition

A bounded spatial and/or temporal canvas defined in `zonda-doc` Core containing an ordered hierarchy of Layers and bound Variables/Tokens, rendered non-destructively from immutable source media. Timed vs. static is a property of a **Composition** (not a Deliverable):

- A **static Composition** contains one or more **Pages** evaluated at `t = 0` without timeline overhead.
- A **timed Composition** carries an exact `zonda-time` **Timeline** of **Tracks** and **Clips**.

## Page

A discrete 2D spatial frame within a static Composition (such as a single image, carousel slide, or PDF page) evaluated at `t = 0` with no timeline overhead.

## Timeline / Track / Clip

The temporal structure of a timed Composition expressed in exact rational/integer `zonda-time` ticks (never raw floats):

- **Timeline**: the ordered temporal container for a timed Composition, defining frame rate and duration.
- **Track**: a horizontal lane within a Timeline (for video, audio, captions, or graphical overlays) establishing stacking and routing order.
- **Clip**: a bounded temporal segment placed on a Track that maps a source media interval or generated element onto exact Timeline in/out points and playback rate.

## Layer

An addressable element inside a Composition (such as a geometric **Shape**, typography, shader effect, image/media element, or nested Composition) carrying transform, styling, blend, and—in timed Compositions—exact `zonda-time` timing properties.

## Blend Mode

How a **Layer** or **Clip** joins what is under it: normal, multiply, screen, overlay, add, difference, soft light, darken or lighten.

## Track Matte

What cuts a **Layer** or **Clip** out: the alpha or the BT.709 luma, plain or inverted, of its source, which is another Layer of the same Page or another **Track** of the same Timeline. A hidden source still cuts. _Avoid_: mask, for the picture that Magic Mask makes.

## Shape

A flat parametric geometric **Layer** inside a Composition (such as a rectangle, rounded card, ellipse, or line) styled with solid or gradient fills, strokes, and corner radii, rendered resolution-independently without rasterizing source assets.

## Timed Text

A text **Layer** over a timed Composition, such as a title or a name, with an exact start and duration on the **Timeline**. It is on no **Track**, is drawn above the Clips and Shapes, and may follow Project Variables for its words, font and color. _Avoid_: caption, which follows a transcript.

## Movement

How a **Clip**, **Shape** or **Timed Text** of a timed Composition comes in, moves while it shows, and goes out: at most one named choice for each, with a length for the ends and a strength for the middle. The choice is stored, not the places it leads to, so it fits again when the item is trimmed. _Avoid_: animation; keyframe, which is a value set by hand at one tick.

## Keyframe

The value of one property of a timed **Layer** at one exact tick, counted from the Layer's start, and how it goes on to the next one: linear, hold, ease in, ease out, ease in and out, or a cubic Bézier curve. The keyframes of one property are its keyframe track, which stands in for the Layer's own value. **Movement** comes on top. _Avoid_: "track" alone, which is a lane of a **Timeline**.

## Camera

How a timed **Composition**, or one **Clip** in it, is seen: a named move, or keyframes for where the camera looks, how close it is and how it is turned, and optionally a drift, the sway of a hand that is the same every time for the same seed. A clip's camera lies under that of its Composition. Clips, Shapes and Timed Texts keep their own places, and captions stay where they are. A pan is named after the way the camera goes, so the picture goes the other way. _Avoid_: **Movement**, which moves one item over the canvas.

## Copy Doc

A first-class plain-text Markdown file stored under `docs/` in a Project and attached to a Deliverable (for scripts, social captions, ad copy, or creative notes). Copy Docs are edited via Commands and captured alongside `zonda.json` in Time Travel Snapshots.

## Variable / Token

A typed, reusable design or content value (color, typography, spacing, copy key, or parameter) that Layers and Compositions reference instead of hardcoding literals. Higher-level Brand Kit or campaign-layer packs bind concrete values to Variables/Tokens without leaking marketing concepts into `zonda-doc` Core.

## Template Slot / Variant

Reusable parameterization primitives in `zonda-doc`:

- **Template Slot**: a named, typed placeholder in a Composition (text, media, or Variable binding) whose content can be swapped without altering layout structure.
- **Variant**: a concrete set of Template Slot and Variable overrides producing an alternate cut, aspect adaptation, locale, or campaign iteration from a shared Composition structure.

## Command

A single typed, validated intent describing one atomic edit operation against a Zonda document (`zonda-doc`) or attached Copy Doc. Commands are defined in `zonda-proto` and emitted by UI interactions, Plugins, or ACP agents; they do not mutate state directly until executed inside a Transaction.

## Transaction

An atomic, all-or-nothing batch of one or more **Commands** validated and applied through `zonda-engine`'s Command Bus. Every human edit, Plugin action, or AI agent turn executes as a Transaction so document invariants hold, undo/redo stays deterministic, revision numbers advance monotonically, and history remains replayable.

## Time Travel Snapshot

An immutable, point-in-time checkpoint of `zonda.json` and attached Markdown Copy Docs stored compressed in `.zonda/history.db` (SQLite) along the Transaction history, enabling instant scrubbing, diffing, and non-destructive recovery without mutating source media or requiring Git internals.

## Turn Diff

A before/after visual and structural comparison between the pre-turn and post-turn **Time Travel Snapshots** produced by an AI agent turn, paired with 1-click atomic undo of the entire turn.

## Smart Media

A non-destructive media reference record inside `zonda-doc` that links a Composition, Layer, or Clip to an immutable source audio, video, image, or font asset along with probed metadata, checksum/size, proxy references, and exact `zonda-time` in/out/rate mappings—never mutating the underlying source file on disk.

## Animation Source

A Bloodshot film that a Project keeps as `animations/<name>.blood`. **Smart Media** that was rendered from it names it in `source_path`, so it can be changed and rendered again into the same record. Snapshots hold its text.

## Smart Media Import

The non-destructive ingestion workflow in `zonda-media` that creates a **Smart Media** record while balancing portability and disk usage without ever mutating source files:

- **Copy**: small assets (images, logos, audio ≤ 25 MB) and all AI-generated outputs are copied into `assets/`.
- **Fonts**: `.ttf` and `.otf` files (≤ 25 MB) are always copied into `assets/`, never path-referenced, so a Project renders the same on every machine. Text uses an imported font by its family name.
- **OS Reflink**: large video assets (> 25 MB) use zero-byte copy-on-write clones (`clonefile` on APFS, `FICLONE` on Btrfs/XFS) into `assets/` when supported on the same filesystem.
- **Path Reference (Fallback)**: on filesystems without reflinks (ext4/NTFS) or across devices, Zonda stores a **path reference** (never a hardlink or symlink, preventing accidental source mutation) paired with 1-click **Relink Missing Media** and **Consolidate Into Project** workflows.

## Project Font

A `.ttf` or `.otf` font imported into a Project as **Smart Media** and stored in `assets/`. A text style selects it by its family name, next to the bundled families (`Liberation Sans`, `Liberation Serif`, `Liberation Mono`). When another font of the same family is used first, the Project Font is **shadowed**: text rarely or never uses it. Fonts installed on the machine are never Project Fonts.

## Export Job

A tracked, asynchronous render/encode task coordinated by `zondad` (executing via `zonda-render` and `zonda-media`) that materializes a Deliverable into output files under `exports/` (PNG, JPG, WebP, PDF, or H.264/AAC MP4) with structured progress, cancellation, and error reporting.

## Plugin

A declarative extension loaded at startup or via explicit **Reload** through a validated manifest (with bounded parsing and capability limits) that provides packs (Brand Kits, Platform Presets, Copy Helpers, Caption/WGSL style packs), `.md` Skills, or external-process Media Tool invocations (such as Whisper). Plugins never mutate core state directly; they return `proto::Command`s for `zondad` to dispatch while respecting Zonda's strict layer firewall.

## Brand Kit

A Plugin-layer declarative pack (never modeled in `zonda-doc` Core) bundling brand palette, typography, logo assets, and tone/voice notes. Applying a Brand Kit emits `proto::Command`s that bind concrete values to core Variables/Tokens and namespaced `ext` metadata.

## Platform Preset

A Plugin-layer declarative pack defining target aspect ratio, pixel dimensions, frame rate, export defaults, and visual safe-zone overlays (for example `9:16`, `4:5`, `1:1`, `16:9`) without embedding platform-specific rules in `zonda-doc` Core.

## Skill

A configurable, plain-Markdown (`.md`) agent workflow definition (built-in Starter Skills, global user overrides in `~/.config/zonda/`, or project-local overrides in `plugins/`, each individually editable or disableable) that teaches an AI agent how to inspect, author, transform, or verify Zonda Projects through Zonda's tools.

## Media Tool

A declarative capability declared by a **Plugin** (either a local external-process executable or a user-configured BYOK HTTPS provider) that analyzes, transforms, or generates media (such as transcription, image generation, background removal, voiceover synthesis, video generation, or masked image erase/inpaint). Every Media Tool writes new outputs non-destructively into `assets/` via **Smart Media** with provenance metadata and never mutates existing source media.

## External MCP Server

A user-configured third-party Model Context Protocol server (local stdio or remote Streamable HTTP) registered in Zonda's user-scoped settings and forwarded alongside Zonda's loopback MCP server in **ACP** `session/new`, letting connected AI agents invoke external tools while importing outputs back into Zonda.

## ACP

Agent Client Protocol — the structured protocol implemented in core crate `zonda-acp` that connects Zonda to external coding and creative agents (such as Claude Code, Gemini CLI, and Codex), exposing Zonda's inspection, rendering, and Transaction-backed editing tools via a token-gated Zonda MCP server passed in `session/new`.
