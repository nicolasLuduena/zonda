# Zonda Domain Glossary

Canonical vocabulary for Zonda. Use these terms consistently across issues, specs, ADRs, code, and tests. Refine and expand via `/domain-modeling` as architecture decisions settle.

## Deliverable

A concrete exportable output unit produced from a Zonda project (for example, a still graphic, video cut, or variant inside a Campaign Pack) that binds a target format, dimensions, locale, or distribution preset to one or more Compositions.

## Composition

A bounded spatial and/or temporal canvas defined in `zonda-doc` Core containing an ordered hierarchy of Layers, an exact `zonda-time` timeline (when timed), and bound Variables/Tokens. Compositions are rendered non-destructively from immutable source media.

## Layer

An addressable element inside a Composition (such as vector geometry, typography, shader effect, media clip, or nested Composition) carrying transform, styling, blend, and exact rational/integer `zonda-time` timing properties.

## Variable / Token

A typed, reusable design or content value (color, typography, spacing, copy key, or parameter) that Layers and Compositions reference instead of hardcoding literals. Higher-level Brand Kit or campaign-layer presets bind concrete values to Variables/Tokens without leaking marketing concepts into `zonda-doc` Core.

## Transaction

An atomic, validated mutation against a Zonda document (`zonda-doc`). Every human edit, Plugin action, or agent operation applies through a Transaction so invariants hold, undo/redo stays deterministic, and document history remains replayable.

## Time Travel Snapshot

An immutable, point-in-time checkpoint of document state captured along the Transaction history, enabling instant scrubbing, diffing, branching, and non-destructive recovery without mutating source media or prior history.

## Plugin

A sandboxed extension loaded via a validated manifest (with bounded parsing and capability limits) that adds custom Layers, effects, `.wgsl` shaders, importers, or exporters while respecting Zonda's strict layer firewall.

## Skill

A structured, reusable agent capability or workflow definition that teaches an AI agent how to inspect, author, transform, or verify Zonda documents and assets through safe, documented interfaces.

## ACP

Agent Client Protocol — the structured protocol Zonda uses to interoperate with external and embedded AI coding/creative agents for tool invocation, document inspection, and Transaction-backed edits.

## Smart Media

A non-destructive media reference inside a Composition that links to immutable source audio, video, or image assets along with metadata, proxies, and exact `zonda-time` in/out/rate mappings—never mutating the underlying source files on disk.
