# Verification

Per-repo verification policy read by `implement`, `implement-spec`, `code-review`, and `verify-*` skills. Machine-specific bindings (remote hosts and default agent models) live in gitignored `.agents/verification.local.md`; a worktree lacks it, so read it from the main checkout (the first path in `git worktree list`).

## Protected paths

Only a test-author commit (`test(<id>): freeze acceptance tests` or `test(<id>): amend frozen tests`) may change or delete these paths or this file. Anyone may add files under them. The test-author adds the tests and fixtures it creates or changes to this list.

Starter globs (test-author commits extend this list as acceptance tests and fixtures are frozen):

- `tests/fixtures/**`
- `tests/snapshots/**`
- `crates/zonda-time/tests/acceptance_exact_time.rs`
- `crates/zonda-doc/tests/acceptance_project_persistence.rs`
- `crates/zonda-doc/tests/acceptance_static_composition_and_import.rs`
- `crates/zonda-doc/tests/acceptance_multipage_composition.rs`
- `crates/zonda-doc/tests/acceptance_timed_composition_and_eval.rs`
- `crates/zonda-doc/tests/acceptance_overlay_and_mp4_model.rs`
- `crates/zonda-doc/tests/acceptance_audio_tracks_and_eval.rs`
- `crates/zonda-doc/tests/acceptance_text_layer.rs`
- `crates/zonda-doc/tests/acceptance_variables_and_bindings.rs`
- `crates/zonda-doc/tests/acceptance_copy_docs.rs`
- `crates/zonda-proto/tests/acceptance_proto_and_bounds.rs`
- `crates/zonda-proto/tests/acceptance_timeline_edit_proto.rs`
- `crates/zonda-engine/tests/acceptance_command_bus_and_undo_redo.rs`
- `crates/zonda-engine/tests/acceptance_time_travel_snapshots.rs`
- `crates/zonda-engine/tests/acceptance_variables_transactions_and_undo.rs`
- `crates/zonda-engine/tests/acceptance_copy_docs_and_snapshots.rs`
- `crates/zonda-engine/tests/acceptance_timeline_edit_transactions.rs`
- `crates/zonda-media/tests/acceptance_smart_media_and_decode.rs`
- `crates/zonda-media/tests/acceptance_h264_mp4_encode.rs`
- `crates/zonda-media/tests/acceptance_audio_mix_and_aac_mp4.rs`
- `crates/zonda-plugin/tests/acceptance_plugin_registry_and_presets.rs`
- `crates/zonda-plugin/tests/acceptance_media_tool_whisper.rs`
- `crates/zonda-plugin/tests/acceptance_starter_skills.rs`
- `crates/zonda-render/tests/acceptance_renderer_and_parity.rs`
- `crates/zonda-render/tests/acceptance_multipage_export_and_parity.rs`
- `crates/zonda-render/tests/acceptance_safe_zone_guides.rs`
- `crates/zonda-render/tests/acceptance_yuv420p_bt709.rs`
- `crates/zonda-render/tests/acceptance_text_rendering_and_parity.rs`
- `crates/zonda/tests/acceptance_cli_and_registry.rs`
- `crates/zonda/tests/acceptance_import_and_export_cli.rs`
- `crates/zonda/tests/acceptance_multipage_export_cli.rs`
- `crates/zonda/tests/acceptance_mp4_export_cli.rs`
- `crates/zonda/tests/acceptance_mp4_audio_export_cli.rs`
- `crates/zonda/tests/acceptance_render_frame_cli.rs`
- `crates/zonda/tests/acceptance_timeline_edit_render_cli.rs`
- `crates/zonda/tests/acceptance_snapshot_cli.rs`
- `crates/zonda/tests/acceptance_tx_and_undo_redo_cli.rs`
- `crates/zonda/tests/acceptance_daemon_cli.rs`
- `crates/zonda/tests/acceptance_text_export_cli.rs`
- `crates/zonda/tests/acceptance_variables_export_cli.rs`
- `crates/zonda/tests/acceptance_workspace_architecture.rs`
- `crates/zonda/tests/acceptance_ci_workflow.rs`
- `crates/zondad/tests/acceptance_daemon_lifecycle_and_sync.rs`
- `crates/zondad/tests/acceptance_daemon_security.rs`
- `crates/zondad/tests/acceptance_plugin_reload_and_presets.rs`
- `crates/zonda-acp/tests/acceptance_acp_client_and_chat_store.rs`
- `crates/zondad/tests/acceptance_acp_ws_and_persistence.rs`
- `crates/zondad/tests/acceptance_variables_mirror_sync.rs`
- `crates/zondad/tests/acceptance_copy_doc_ws_sync.rs`
- `crates/zondad/tests/acceptance_timeline_edit_mirror_sync.rs`
- `crates/zondad/tests/acceptance_command_registry.rs`
- `crates/zondad/tests/acceptance_command_registry_brand_presets.rs`
- `crates/zonda-ui/tests/acceptance_i18n_and_theme.rs`
- `crates/zonda-ui/tests/acceptance_daemon_and_switcher.rs`
- `crates/zonda-ui/tests/acceptance_headless_shell.rs`
- `crates/zonda-acp/tests/acceptance_agent_host_and_mcp_config.rs`
- `crates/zondad/tests/acceptance_mcp_server_and_turn_snapshots.rs`
- `crates/zondad/tests/acceptance_whisper_media_tool.rs`
- `crates/zonda-ui/tests/acceptance_workspace_layout.rs`
- `crates/zonda-acp/tests/acceptance_render_frame_host_contract.rs`
- `crates/zondad/tests/acceptance_render_frame_mcp.rs`
- `crates/zondad/tests/acceptance_skills_reload_and_toggle.rs`
- `crates/zonda-ui/tests/acceptance_command_palette.rs`
- `crates/zonda-ui/tests/acceptance_headless_command_palette.rs`
- `crates/zonda-ui/tests/acceptance_canvas_viewport_and_slide_strip.rs`
- `crates/zonda-ui/tests/acceptance_brand_presets_sidebar.rs`
- `crates/zondad/tests/acceptance_time_travel_command_registry.rs`
- `crates/zonda-ui/tests/acceptance_time_travel_drawer.rs`
- `crates/zonda-ui/tests/acceptance_safe_zone_overlay.rs`
- `crates/zondad/tests/acceptance_export_jobs_ws.rs`
- `crates/zonda-ui/tests/acceptance_export_drawer.rs`
- `crates/zonda-ui/tests/acceptance_canvas_layer_manipulation.rs`
- `crates/zonda-ui/tests/acceptance_deliverables_sidebar.rs`
- `crates/zonda-ui/tests/acceptance_acp_chat_pane.rs`
- `crates/zonda-ui/tests/acceptance_layers_sidebar.rs`
- `crates/zonda-ui/tests/acceptance_copy_doc_editor.rs`
- `crates/zondad/tests/acceptance_media_import_ws.rs`
- `crates/zonda-ui/tests/acceptance_smart_media_sidebar.rs`
- `crates/zondad/tests/acceptance_command_registry_skills_reload.rs`
- `crates/zonda-ui/tests/acceptance_skills_sidebar.rs`
- `crates/zonda-ui/tests/acceptance_transcript_viewer.rs`
- `crates/zondad/tests/acceptance_campaign_pack_e2e.rs`
- `crates/zonda-ui/tests/acceptance_campaign_pack_ui_e2e.rs`
- `crates/zonda-acp/tests/session_config_and_attachments.rs`
- `crates/zondad/tests/chat_config_and_attachments.rs`
- `crates/zonda-ui/tests/chat_composer_controls.rs`
- `crates/zonda-proto/tests/acceptance_ai_native_commands_proto.rs`
- `crates/zonda-engine/tests/acceptance_ai_native_commands_engine.rs`
- `crates/zonda-acp/tests/acceptance_ai_native_host_contract.rs`
- `crates/zondad/tests/acceptance_mcp_plugins_and_history.rs`
- `crates/zondad/tests/acceptance_mcp_media_and_export.rs`
- `crates/zondad/tests/acceptance_workspace_context_injection.rs`
- `crates/zonda-ui/tests/acceptance_chat_workspace_context.rs`
- `crates/zondad/tests/acceptance_ai_native_mcp_e2e.rs`
- `crates/zondad/tests/acceptance_mcp_create_brand_kit.rs`
- `crates/zondad/tests/acceptance_mcp_project_lifecycle.rs`
- `crates/zonda-ui/tests/acceptance_mcp_switch_project_ui.rs`
- `crates/zonda-acp/tests/acceptance_external_mcp_registry.rs`
- `crates/zondad/tests/acceptance_external_mcp_passthrough.rs`
- `crates/zonda-ui/tests/acceptance_external_mcp_settings_ui.rs`
- `crates/zonda-plugin/tests/acceptance_media_tool_generalized.rs`
- `crates/zondad/tests/acceptance_secrets_and_media_jobs.rs`
- `crates/zonda-ui/tests/acceptance_providers_and_media_jobs.rs`
- `crates/zonda-proto/tests/acceptance_image_gen_proto.rs`
- `crates/zonda-plugin/tests/acceptance_image_gen_plugin.rs`
- `crates/zondad/tests/acceptance_image_gen_e2e.rs`
- `crates/zonda-ui/tests/acceptance_image_gen_ui.rs`
- `crates/zonda-proto/tests/acceptance_matte_segment_proto.rs`
- `crates/zonda-plugin/tests/acceptance_matte_segment_plugin.rs`
- `crates/zondad/tests/acceptance_matte_segment.rs`
- `crates/zonda-ui/tests/acceptance_matte_segment_ui.rs`
- `crates/zonda-proto/tests/acceptance_audio_synth_proto.rs`
- `crates/zonda-plugin/tests/acceptance_audio_synth_plugin.rs`
- `crates/zondad/tests/acceptance_audio_synth_e2e.rs`
- `crates/zonda-ui/tests/acceptance_audio_synth_ui.rs`
- `crates/zonda-plugin/tests/acceptance_video_gen_manifest.rs`
- `crates/zondad/tests/acceptance_video_gen_media_tool.rs`
- `crates/zonda-ui/tests/acceptance_video_gen_ui.rs`
- `crates/zonda-proto/tests/acceptance_inpaint_edit_proto.rs`
- `crates/zondad/tests/acceptance_inpaint_edit_jobs.rs`
- `crates/zonda-ui/tests/acceptance_inpaint_mask_overlay.rs`
- `crates/zonda-doc/tests/acceptance_shape_layer.rs`
- `crates/zonda-engine/tests/acceptance_shape_commands_and_undo.rs`
- `crates/zonda-render/tests/acceptance_shape_rendering_and_parity.rs`
- `crates/zondad/tests/acceptance_mcp_shape_authoring.rs`
- `crates/zonda-ui/tests/acceptance_shape_authoring_ui.rs`
- `crates/zonda-proto/tests/acceptance_layout_diagnostics.rs`
- `crates/zonda-plugin/tests/acceptance_design_cheat_sheet_skill.rs`
- `crates/zondad/tests/acceptance_layout_diagnostics_mcp.rs`
- `crates/zonda-ui/tests/acceptance_text_safe_margin_overlay.rs`
- `crates/zonda-proto/tests/acceptance_turn_diff_proto.rs`
- `crates/zondad/tests/acceptance_turn_diff_and_snapshot_render.rs`
- `crates/zonda-ui/tests/acceptance_turn_diff_ui.rs`
- `crates/zonda-proto/tests/acceptance_font_fallback_diagnostic.rs`
- `crates/zonda-render/tests/acceptance_font_families.rs`
- `crates/zonda-media/tests/acceptance_font_import.rs`
- `crates/zonda/tests/acceptance_project_fonts_cli.rs`
- `crates/zondad/tests/acceptance_font_fallback_mcp.rs`
- `crates/zondad/tests/acceptance_brand_kit_reload_and_apply.rs`
- `crates/zonda-acp/tests/acceptance_chat_step_order_store.rs`
- `crates/zondad/tests/acceptance_chat_step_order_persistence.rs`
- `crates/zonda-ui/tests/acceptance_chat_turn_order.rs`
- `crates/zonda-ui/tests/acceptance_chat_long_turn_layout.rs`
- `crates/zondad/tests/acceptance_secrets_config_dir_guard.rs`
- `crates/zonda-plugin/tests/acceptance_media_tool_url_credentials.rs`
- `crates/zonda-ui/tests/acceptance_copy_doc_draft_safety.rs`
- `crates/zonda-acp/tests/acceptance_chat_corrupt_files.rs`
- `crates/zonda-acp/tests/acceptance_chat_unreadable_report.rs`
- `crates/zondad/tests/chat_support/mod.rs`
- `crates/zondad/tests/acceptance_chat_turn_recovery.rs`
- `crates/zondad/tests/acceptance_chat_live_snapshot.rs`
- `crates/zonda-ui/tests/acceptance_chat_late_events.rs`
- `crates/zonda-ui/tests/acceptance_chat_live_snapshot_pane.rs`
- `crates/zonda-ui/tests/acceptance_chat_resync_headless.rs`
- `crates/zonda-render/tests/acceptance_effect_alpha_parity.rs`
- `crates/zonda-render/tests/acceptance_image_cache_refresh.rs`
- `crates/zonda-render/tests/acceptance_filtered_shape_limits.rs`
- `crates/zonda-proto/tests/acceptance_shape_diagnostic_bounds.rs`
- `crates/zondad/tests/acceptance_visual_bounds_diagnostics.rs`
- `crates/zonda-ui/tests/acceptance_viewport_image_refresh.rs`
- `crates/zonda-doc/tests/acceptance_image_import_validation.rs`
- `crates/zonda-doc/tests/acceptance_missing_media.rs`
- `crates/zonda-media/tests/acceptance_media_orientation_and_cover_art.rs`
- `crates/zonda/tests/acceptance_media_orientation_cli.rs`
- `crates/zondad/tests/acceptance_media_orientation_mcp.rs`
- `crates/zonda-ui/tests/acceptance_filmstrip_orientation.rs`
- `crates/zonda-ui/tests/acceptance_project_scoped_edits.rs`
- `blood/pkg/data/acceptance_no_auto_export_tests.blood`
- `blood/pkg/acp/acceptance_no_auto_export_tests.blood`
- `blood/pkg/acp/managed_tests.blood`
- `blood/pkg/acp/acceptance_managed_auto_update_tests.blood`
- `blood/apps/zondad/tests/chat_settings_tests.blood`
- `blood/apps/zondad/tests/acceptance_managed_auto_update_tests.blood`
- `blood/apps/player/film_scrub_play_tests.blood`
- `blood/apps/zonda_ui/panels/player/scrub_play_tests.blood`
- `blood/apps/zonda_ui/panels/timeline/scrub_play_tests.blood`
- `blood/apps/zonda_ui/flows/scrub_play.desk`

## Threat model and adversarial checks

Read by the Adversarial subagent in `code-review`.

- **Strict layer firewall**: `anomalyco/rune` must NEVER be imported outside `zonda-ui`; marketing/Brand Kit concepts must NEVER leak into `zonda-doc` Core; enforce the downward crate DAG (ADR-0001) via Cargo metadata + `acceptance_workspace_architecture`; PDD Kit / Verus formal proofs (`node .github/pdd-kit/trust-gate.mjs verus`) must pass for `crates/zonda-time` and `crates/zonda-doc`.
- **Localhost daemon security**: `zondad` and its token-gated Zonda MCP server MUST bind strictly to loopback (`127.0.0.1` / `[::1]`), require a per-user `0600` bearer token (stored in `$XDG_RUNTIME_DIR` or `~/.config/zonda`), validate `Origin` and `Host` headers to block DNS rebinding and drive-by browser requests, and enforce canonical path-traversal guards on project open, Copy Doc access, and media import/export. Adversarial tests must verify that requests with a foreign `Origin`, invalid `Host`, missing/invalid token, or traversal path are rejected.
- **Safe untrusted parsing & bounds**: check size and depth limits before decoding or allocating from untrusted `zonda.json`, plugin manifests, `.wgsl` shaders, or media metadata; no panics, unwraps, or unchecked indexing on untrusted input.
- **Non-destructive media & exact time**: source media files must NEVER be mutated (path references—never hardlinks or symlinks—when reflinks are unavailable); timed edits must use exact rational/integer `zonda-time` ticks (never raw floats); match domain structs/enums exhaustively without dropping fields via `..`.
- **Generic BCP-47 i18n**: no hardcoded UI display strings or hardcoded two-language enums; all UI copy flows through Fluent (`.ftl`) catalogs.

## Verification suites and execution tiers

The one place suite commands live: `verify-<app>` points here and never copies them. Each suite runs where configured during development: `local` (in this checkout), `ci` (verified via CI on the PR), or `remote` (offloaded via `.agents/verification.local.md`).

| Suite | Command | Tier |
| --- | --- | --- |
| `unit-tests` | `cargo test --workspace` | `local` |
| `lint-and-types` | `cargo clippy --workspace --all-targets -- -D warnings` | `local` |
| `architecture-check` | `cargo test -p zonda --test acceptance_workspace_architecture` | `local` |
| `verus-trust-gate` | `node .github/pdd-kit/trust-gate.mjs verus --crate crates/zonda-time && node .github/pdd-kit/trust-gate.mjs verus --crate crates/zonda-doc` | `local` *(also run in `ci`)* |
| `ui-headless-smoke` | Headless `zonda-ui` `--snap`/`--tree`/`--script` check (`warnings == []`, tree structure & snapshot goldens; `0 frames > 8.33 ms` on `local` reference hardware only) | `local` |
| `ui-headless-ci` | Headless `zonda-ui` under software Vulkan (`lavapipe`): asserts `warnings == []`, element tree structure, and snapshot goldens (no hardware frame-budget gate; runs inside `check-and-test` reusing workspace-built binaries) | `ci` |
| `release-and-e2e` | `cargo test --workspace --release` *(CI on nightly `schedule` & `workflow_dispatch`; full release build & Campaign Pack export E2E)* | `ci` |

### Frame-budget & render parity tolerances

- **120Hz frame-budget assertions (`0 frames > 8.33 ms`)**: Run on `local` reference GPU hardware (e.g., AMD Radeon 780M / RADV, per `docs/spikes/p0-1-viewport-120hz.md`). Software Vulkan rasterizers in `ci` (`lavapipe` / `llvmpipe`) do not gate on 8.33 ms frame times and instead assert `warnings == []`, structured element tree invariants, and snapshot goldens.
- **Render parity**:
  - **Same-process, same-format headless renders** (e.g., offscreen PNG export vs. golden): **exact** pixel equality.
  - **Cross-format or cross-process comparisons** (e.g., live `zonda-ui` isolated `Rgba16Float` / `srgb_blend` viewport layer vs. offscreen `Bgra8Unorm` / PNG export, or across Vulkan adapters): **max per-channel Δ ≤ 2/255** or **PSNR ≥ 45 dB**.
  - **Lossy codecs** (H.264 MP4, JPG, WebP): decoded frame comparison against golden within explicit codec-appropriate tolerances.
