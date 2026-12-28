# `apps/zondad`

Local loopback control-plane daemon (`docs/adr/0002-daemon-lifecycle-transport-and-security.md`). Owns project sessions, serialized edits, background media/plugin watchers, export/job workers, and the token-gated Zonda MCP server.

## First-check commands

Run from the repository root:

```sh
tools/heavy tools/blood check apps/zondad
tools/build-bin zondad.main -o out/zondad && tools/build-bin mock_acp.main -o out/zonda-mock-acp && tools/build-bin mock_media_tool.main -o out/zonda-mock-media-tool
tools/heavy tools/ci-test apps/zondad
harness/soak/run check out/zondad
```

## Security firewall

- **Loopback-only bind & `0600` bearer token**: bind strictly to loopback (`127.0.0.1` / `[::1]`, default `127.0.0.1:0`) and write `daemon.json` with `0600` permissions via `apps/zondad/discovery.blood` (`write_discovery`).
- **Pre-routing `Gate.check`** (`apps/zondad/security.blood`): runs on the raw HTTP request head before parsing or routing (covering unknown routes and WebSocket upgrades):
  - Rejects non-loopback or mismatched `Host` headers (DNS-rebinding guard).
  - Rejects any request carrying an `Origin` header (drive-by browser guard).
  - Compares SHA-256 digests of bearer tokens (never stores raw tokens in `Gate`; `Sender` intentionally omits `Show`). `Agent` session tokens unlock only `MCP_PATH` (`/v1/mcp`).
- **Canonical path-traversal guards**: validate and confine all project open, Copy Doc, media asset, and export paths through the canonical `pkg/doc` and `apps/zondad/paths.blood` guards (`verify_existing_child_within_root`, `resolve_project_asset_path`, `resolve_copy_doc_path`, `resolve_project_export_path`). Never trust raw client paths or follow symlinks outside the project root.

## `watch` ownership (`apps/zondad/live/`)

- Two background tasks run beside the event loop: `apps/zondad/live/media.blood` (`follow_media`) for open-project media/fonts and `apps/zondad/live/plugins.blood` (`follow_plugins`) for project and settings plugins/skills.
- Both wrap `watch.Watch` inside linear `Ears` (`apps/zondad/live/ears.blood`) and never follow symlinks to or inside watched folders.
- File-system events are hints only: workers wait for `REST_MS` quiescence and re-read disk truth, so missed/spurious notices and Zonda's own writes are harmless. Exhausted OS watch limits emit `file_watch_limited` and retry on `RETRY_MS`.

## Agents that edit at the same time (`apps/zondad/edit/seen.blood`)

- No locks: `Session.changed` stages an edit, `Watch.check` compares it thing by thing (`apps/zondad/edit/objects.blood`) with what the calling agent's session (its `Seat`) has seen, and only then is it written. A conflict refuses the whole edit and shows the things as they are now. The user is never refused.
- Comparing two states finds what an edit touches, so a new command needs nothing here. A new kind of thing in the document, or a new Zonda extension, belongs in `things_beside` (and `ext_owner`).
- Commit through `Desk.apply` (media tools: `Desk.commit_media`), never through `s.store.commit`, and take files back that were written for a commit that is refused.
- A new tool that shows an agent the project's values belongs in `Watch.saw_answer`. What `ext` and the Variable bindings say of a thing is seen apart from the thing (`BESIDE`, `BOUND`).
- What an agent's job made is paid for, so it always gets into the project. Only a layer that others changed is left as it is: `Refuses.Layers` refuses that, and the job then adds just its asset (`MediaJobSpec.set_aside`). Transcriptions, recordings and the user's jobs are never refused.
- Files under `<project>/plugins/` (`create_brand_kit`) are not part of the document and not watched: one that is there is only replaced with `overwrite`.
- A `ChangeLog` exists only while an agent has a token for the project, and everything in it is bounded.

## MCP server conventions (`apps/zondad/mcp/`)

- Exposed solely at `MCP_PATH` (`/v1/mcp`, `apps/zondad/mcp/routes.blood`).
- All project reads/edits execute through `Desk.use_tool` (`apps/zondad/mcp/tools.blood`) on the serialized per-project edit workers (`apps/zondad/edit/`), preserving pre-turn state for chat undo/reversion and mapping failures through `tool_error`.
- Keep experimental Code Mode (`--code-mode` / `ZONDA_CODE_MODE`, `apps/zondad/mcp/code_mode.blood`) off by default.

## Soak verification

- Run `harness/soak/run check out/zondad` after modifying routes, edit sessions, watchers, or MCP tool execution to verify multi-step durability and zero lost edits (use `harness/soak/run soak out/zondad --minutes N` for longer concurrent stress).
