# ADR-0003: Whisper as an External-Process Tool Plugin

- **Status:** Accepted
- **Date:** 2026-12-15

## Context

Zonda v0.1 includes local multilingual speech-to-text transcription (testing `en` and `es` via generic BCP-47/ISO language tags) to generate timestamped transcripts, caption clips, and transcript-to-cut edits. Meanwhile, Zonda's v0.1 plugin system (`zonda-plugin`) is declarative (manifests, `.wgsl` shaders, `.md` Skills, Brand Kits, Platform Presets) and intentionally omits an in-process native plugin ABI or sandbox.

Leaving Whisper's integration architecture unspecified risks pulling `whisper-rs` (which embeds a C++/CMake/GGML build and optional CUDA/Vulkan/Metal backends) directly into `zonda-plugin` or the core Cargo workspace, breaking fast Rust builds and making CI testing depend on heavyweight model files.

## Decision

Whisper transcription is implemented as a **declarative external-process Media Tool plugin**:

1. **Declarative manifest contract:** A tool plugin manifest (loaded by `zonda-plugin` at startup or explicit Reload) declares the tool ID, executable name or configured binary path (e.g., `whisper-cli` from `whisper.cpp`), explicit argument template (input audio file, BCP-47/ISO language tag, model path, JSON output mode), bounded execution timeout, and bounded stdout/output size limits.
2. **Safe subprocess execution:** The host (`zondad` / `zonda-media`) extracts or prepares read-only audio input and invokes the configured executable directly via OS argv arrays (`Command::new(bin).args(...)`)—never via a shell (`sh -c`)—preventing command injection from filenames or language tags.
3. **Structured JSON word-timing contract:** The tool emits JSON word-level timings (exact start/end timestamps converted into `zonda-time` ticks, token text, and language tag). `zonda-plugin` parses this bounded JSON output and returns typed `proto::Command`s that `zondad` dispatches through `zonda-engine` to save the transcript asset under `assets/` and insert caption clips.
4. **First-class CI mocking:** Because the contract is a clean external binary + JSON output schema, CI and unit tests point the plugin manifest at a tiny deterministic mock executable (returning fixture word timings for `en` and `es`), requiring zero C++ compilation, zero Whisper model weights, and zero GPU acceleration in CI.

## Alternatives Considered

- **Embed `whisper-rs` inside `zonda-plugin`:** Rejected; pulls C++/CMake/GGML toolchains into the Rust workspace, inflates compile times across all contributors, introduces GPU backend build fragility, and breaks `zonda-plugin`'s purely declarative architecture.
- **Create a feature-gated native `zonda-whisper` crate:** Rejected for v0.1; still requires maintaining C++ bindings and model-runtime packaging inside Zonda, and creates a one-off mechanism instead of validating the reusable Media Tool plugin seam (which later covers other local CLI AI tools).
- **In-process WASM/dynamic-library plugin ABI:** Rejected; unnecessary complexity and sandboxing surface for v0.1.

## Consequences

- **Positive:** `zonda-plugin` stays 100% declarative Rust; workspace builds remain fast and free of C++/GGML dependencies; CI deterministically tests full transcription, caption generation, and transcript-to-cut flows via a mock CLI; users can swap Whisper backends or models (CPU, Vulkan, ROCm, Metal) without recompiling Zonda.
- **Trade-off:** End users running local transcription need a compatible `whisper-cli` binary and model file configured (or bundled later by an installer), and process startup adds minor one-time latency per transcription job (negligible relative to audio inference time).
- **Verification invariants (`docs/agents/verification.md`):** Bounded parsing on manifest and JSON timing output; no shell interpolation of untrusted paths/tags; generic BCP-47/ISO language tags (no two-language enum); source media remains strictly immutable.
