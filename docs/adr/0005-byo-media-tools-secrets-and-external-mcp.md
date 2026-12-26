# ADR-0005: Generalized BYO Media Tools, User Secret Store, and External MCP Passthrough

- **Status:** Accepted
- **Date:** 2026-12-20

## Context

ADR-0003 established Zonda's declarative external-process **Media Tool** seam for local Whisper transcription (`MediaToolKind::Transcribe`), keeping heavyweight model runtimes out of `zonda-plugin` and the Rust workspace.

To deliver on Zonda's core local-first *"Canva + CapCut + AI media generation"* promise without ever introducing Zonda-hosted SaaS billing, credit wallets, or proxy servers, users need a low-friction Bring-Your-Own (BYO) path to generate and transform media—images, background cutouts, voiceover TTS, AI video (e.g., Higgsfield, Kling, Veo, or local models), and masked image erase/inpaint—using either:

1. Local open-weight tools running on their machine,
2. Their own cloud API keys (BYOK), or
3. External MCP servers they already configure and use with their AI subscriptions.

Two structural risks arise if this is left unstandardized:

1. **Secret leakage into Git-friendly Projects:** Storing API keys or bearer tokens inside `zonda.json` or project-local `plugins/` manifests would leak credentials whenever users share or commit a Project folder.
2. **Unbounded outbound network / subprocess exposure:** Allowing arbitrary manifests to invoke shells, reach private/loopback host metadata endpoints (SSRF), or stream unbounded payloads into `zondad` would break Zonda's threat model (`docs/agents/verification.md`).

## Decision

### 1. Generalized Media Tool Execution Modes (Extending ADR-0003)

`zonda-plugin`'s declarative `MediaToolManifest` extends beyond `Transcribe` to cover additional capability kinds (`image_gen`, `matte_segment`, `audio_synth`, `sound_effect`, `video_gen`, `inpaint_edit`) and supports **two** declarative execution backends—both managed by `zondad` as tracked asynchronous jobs (with progress, cancellation, and atomic Smart Media import into `assets/` plus provenance metadata under `ext["zonda.media_provenance"]`):

1. **Local External-Process Backend (ADR-0003):** Invokes a validated executable directly via OS argv arrays (never via a shell) with bounded timeout and output size limits.
2. **Declarative HTTPS / Async-Poll Backend (BYOK):** Declares an HTTPS endpoint, header/body JSON templates referencing named secrets, optional async poll endpoint with status/output JSON extractors, bounded timeouts, and bounded response/download byte limits. A queue that gives its result at another address than its status names that in `poll.result_url_template`, under the same URL rules. A voice provider whose JSON answer also says when each character is spoken names that in `result.character_alignment`: the JSON `paths` to look at in order, and the three fields that hold the characters and their start and end in seconds. `zondad` makes at most 2,048 word timestamps of it for the job's result. An alignment that is missing or malformed gives none and never fails the job. It needs a JSON answer, so it cannot stand beside `response_mode: raw_binary`. A JSON answer is at most 32 MiB, which leaves room for audio in base64.

A bundled service recipe with a tool that costs far more than people expect, such as video, says so with `high_cost: true`; the settings show it on the service's card.

### 2. User-Scoped Secret Store & `${env:NAME}` References (T3 Code / OpenCode Pattern)

Credentials and API keys are strictly **user-scoped**, never Project-scoped:

- Plugin manifests and External MCP Server configs **never** store raw secrets; they reference secrets strictly by name (e.g., `${secret:higgsfield_api_key}` or `${env:OPENAI_API_KEY}`).
- Zonda resolves named secrets from OS environment variables (`${env:...}`) or a user-only local secret store under `~/.config/zonda/` written with `0600` file permissions on Unix (saving secrets creates a missing directory as `0700` and leaves the mode of an existing one unchanged), managed through a masked **Providers / Keys** UI in `zonda-ui`.
- Validation in `zonda-doc` and `zonda-plugin` rejects raw credential patterns where secret references are expected, and `zondad` never echoes resolved secret values back to UI responses, logs, transcripts, or `zonda.json`.

### 3. External MCP Server Passthrough in ACP `session/new`

Following T3 Code's centralized MCP model, users can configure third-party **External MCP Servers** (`McpTransport::Stdio` or `McpTransport::Http`, already modeled in `zonda-acp::McpServerConfig`) once in user-scoped settings under `~/.config/zonda/`.

When `zondad` starts an ACP session (`session/new`), it forwards Zonda's own loopback token-gated MCP server **plus** all enabled user-configured External MCP Servers (with secret references resolved in-memory for headers/env at launch time) to the connected ACP harness (Claude Code, Gemini CLI, Codex, OpenCode).

### 4. Mandatory Security & CI Testing Guardrails

- **HTTPS-only by default:** Declarative HTTP Media Tools require `https://` URLs and reject private/link-local/loopback IP ranges by default to block SSRF (an explicit opt-in test-only loopback override exists solely for hermetic local/CI mock HTTP servers).
- **No shell execution:** Neither local Media Tools nor Stdio External MCP Servers are ever invoked through a shell interpreter.
- **Bounded resources:** Every request, poll loop, JSON response, and downloaded media asset enforces explicit timeout, iteration, and byte-size ceilings before buffering or writing to disk.
- **Non-destructive provenance:** Every generated or edited output is written as a **new** file under `<project>/assets/` via Smart Media import; existing source assets are never overwritten or mutated in place.
- **Hermetic CI mocking:** Every capability slice (`image_gen`, `matte_segment`, `audio_synth`, `sound_effect`, `video_gen`, `inpaint_edit`) must be end-to-end testable offline in CI using deterministic mock subprocesses or loopback mock HTTP fixtures—requiring zero live cloud keys or model weights.

## Alternatives Considered

- **Subprocess-only for cloud APIs (requiring users to install a CLI wrapper per vendor):** Rejected as the sole path; forcing non-technical users to install and maintain separate Node/Python CLI wrappers just to call Higgsfield, Imagen, or ElevenLabs breaks the "1-minute BYO setup" goal. Keeping both subprocesses and declarative HTTPS manifests covers both simple REST/poll APIs and exotic local/custom tools.
- **Hardcode vendor SDKs (OpenAI, Google, ElevenLabs, Higgsfield) directly in `zondad`:** Rejected; couples Zonda releases to fast-moving third-party vendor APIs and violates Zonda's declarative plugin architecture.
- **Store API keys inside `zonda.json` or project-local `plugins/`:** Rejected; unacceptable credential-leak risk for local-first, Git-friendly Project folders.
- **Offer Zonda-hosted proxy billing / credits:** Rejected; contradicts Zonda's core local-first, BYO-subscription identity.

## Consequences

- **Positive:** Users can bring any combination of local models, BYOK cloud APIs, or third-party MCP servers in minutes with zero vendor lock-in and zero credential risk in Project folders. `zonda-doc` Core stays strictly domain-agnostic and free of vendor/provider concepts.
- **Trade-off:** `zondad` gains an outbound HTTPS client for declarative BYOK Media Tools, requiring strict SSRF, TLS, timeout, and response-size enforcement and adversarial tests in `crates/zondad/tests/`.
- **Verification invariants (`docs/agents/verification.md`):** No secrets persisted inside Project folders or returned unmasked by `zondad`; no shell execution; HTTPS-only + SSRF host guards + bounded payload sizes on declarative HTTP tools; non-destructive Smart Media asset creation; exhaustive enum matching on `MediaToolKind`.
