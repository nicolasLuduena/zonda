# Zonda Invariants

Status: normative

**Core rule:** extend the canonical owner; never mirror validation, codecs, security gates, or domain state locally. Query live symbols with `tools/blood map` and `tools/blood show` rather than copying signatures into docs.

## Where each rule lives

| Document | Single owner for |
|---|---|
| `AGENTS.md` | Repo-wide agent handbook, workspace layout, Blood inner-loop tooling, machine-sharing rules, traps, and review/clean-room guardrails |
| `docs/invariants.md` | Normative subsystem ownership map, canonical entry-point symbols, and PR review checklist |
| `GLOSSARY.md` | Canonical domain vocabulary and prohibited synonyms |
| `docs/adr/`, `docs/blood/adr/` | Architecture Decision Records explaining why boundaries, security gates, and runtime choices exist |
| `docs/agents/verification.md` | Threat-model checks, protected test paths, verification suites, and frame/render tolerances |
| `vendor/README.md` | Pinned Blood commit, vendored `ui` package, and Linux host patch ownership |

## Canonical owners

| Concern | Canonical owner files | Entry-point symbols |
|---|---|---|
| Exact rational/Flicks time | `pkg/time/ticks.blood`, `pkg/time/rational.blood` | `Ticks`, `Rational`, `FrameRate`, `TimeRange` |
| Core document schema & validation | `pkg/doc/project.blood`, `pkg/doc/validate.blood`, `pkg/doc/load.blood`, `pkg/doc/write.blood` | `Project`, `Project.validate`, `load_project_dir`, `load_project_dir_readonly`, `save_project_dir`, `write_atomic` |
| Keyframes, motion & compositing specs | `pkg/doc/keyframe.blood`, `pkg/doc/motion.blood`, `pkg/doc/compositing.blood`, `pkg/doc/eval.blood`, `pkg/doc/eval_timed_compositing.blood` | `Keyframe`, `Interpolation`, `ItemMotion`, `BlendMode`, `TrackMatte`, `Project.validate_timed_mattes`, `Project.timed_matte_candidates`, `Track.video_at` |
| Beats of the song & cuts to them | `pkg/doc/beats.blood`, `pkg/doc/sound.blood`, `pkg/proto/beats.blood` | `even_out`, `nearest_beat`, `beats_of`, `SoundExt.set_beats`, `set_beats_command`, `plan_cut_to_beats`, `FrameRate.nearest_frame_start` |
| Song to add when posting & plain web pages | `pkg/doc/song.blood`, `pkg/proto/song.blood` | `song_to_add`, `SongToAdd`, `SoundExt.set_song`, `set_song_command`, `song_time`, `parse_song_time`, `is_plain_page` |
| Templates, Template Slots (media & text), movement & Save as template (`#262`, `#263`, `#264`) | `pkg/doc/template_slots.blood`, `pkg/doc/template.blood`, `pkg/doc/template_json.blood`, `pkg/doc/template_export.blood`, `pkg/doc/template_export_write.blood`, `pkg/proto/template.blood`, `apps/library_publish/template.blood`, `apps/zondad/library/template.blood`, `apps/zondad/library/template_export.blood`, `apps/zonda_cli/commands_template.blood`, `apps/zonda_ui/panels/media/template.blood`, `apps/zonda_ui/panels/media/save_template.blood`, `apps/zonda_ui/panels/export/template_text.blood` | `TemplateSlotsExt`, `TemplateSlot`, `TemplateSlotKind`, `fit_template_text`, `example_text_slots_for_composition`, `read_template_slots_ext`, `TemplateDocument`, `TemplateMotions`, `template_features_supported`, `inspect_template_export`, `plan_export_template`, `write_template_export_folder`, `cover_transform`, `resolve_template_text_variables`, `plan_apply_template`, `handle_library_template_inspect`, `handle_library_template_save`, `prepare_template_apply`, `Desk.commit_prepared_template_apply`, `execute_template_save`, `view_template_canvas_preview`, `view_save_template_dialog`, `example_text_labels_for_deliverable` |
| Transaction engine, undo/redo & timeline replay | `pkg/engine/bus.blood`, `pkg/engine/store.blood`, `pkg/engine/apply.blood`, `pkg/engine/history.blood`, `pkg/engine/replay.blood` | `CommandBus`, `ProjectStore`, `apply_command`, `HistoryEntry`, `apply_diff_op` |
| Protocol & strict JSON codecs | `pkg/proto/command.blood`, `pkg/proto/command_json.blood`, `pkg/proto/compositing_command.blood`, `pkg/proto/diff.blood`, `pkg/proto/diff_codec.blood` | `Command`, `Transaction`, `TrackMatteUpdate`, `ZOrderUpdate`, `DocumentDiff`, `DiffOp`, `decode_diff_op` |
| Fluent BCP-47 i18n catalogs & bundling | `pkg/i18n/catalog.blood`, `pkg/i18n/locale.blood`, `pkg/i18n/bundled.blood`, `pkg/i18n/locales/`, `pkg/i18n/gen_bundled.py` | `Catalog`, `bundled`, `parse_locale`, `Catalog.format_key` |
| GPU rendering, which WGSL is drawn (`#209`) & compositing | `apps/render/scene.blood`, `apps/render/offscreen.blood`, `apps/render/effects.blood`, `apps/render/effects_slot.blood`, `apps/render/composite.blood`, `pkg/doc/effect_gate.blood`, `pkg/data/data.blood` | `SceneRenderer`, `SceneRenderer.effect_faults`, `OffscreenGpu`, `BuiltinEffect`, `EffectPolicy`, `classify_builtin_digest`, `builtin_effect_wgsl_by_digest`, `CompositeSlotState` |
| Custom shader packs: what a shader may hold, how packs are read, and which of a project's shaders they are | `pkg/wgsl/check.blood`, `pkg/plugins/shader_packs.blood`, `pkg/presets/shader_pack.blood`, `pkg/doc/installed_shaders.blood` | `check_shader`, `PluginRegistry.installed_shaders`, `ShaderPackManifest`, `InstalledShaders.find`, `EffectPolicy.draws` |
| Canvas text shaping & bundled fonts | `apps/text/engine.blood`, `apps/text/layout.blood`, `apps/text/fonts.blood`, `apps/text/project_fonts.blood` | `TextEngine`, `TextEngine.shape_text_layer`, `TextEngine.rasterize_text_layer`, `ProjectFonts`, `FontCache` |
| Layout diagnostics (text overflow, safe zones) | `apps/render/layout.blood`, `pkg/diagnostics` | `layout_diagnostics`, `SceneRenderer.page_layout_diagnostics`, `measure_text_for_diagnostics`, `applied_safe_zones` |
| Still pages on the canvas | `apps/zonda_ui/panels/canvas/live.blood` | `LivePage`, `State.tend_live`, `State.pump_live`, `State.has_drawn` |
| Safe media open (`media_open`, never raw `avformat_open_input`) | `apps/media_open/media_open.h`, `apps/media_import/media.blood`, `apps/media_import/consolidate.blood`, `apps/media_import/relink.blood` | `media_open`, `media_open_bounded`, `probe_video`, `probe_audio`, `smart_media_import`, `consolidate_project_media` |
| SVG pictures: what one may hold, its limits, and its pixels at any size (never through FFmpeg) | `pkg/picture/svg.blood`, `pkg/picture/svg_css.blood`, `apps/media_import/svg.blood`, `apps/render/svg.blood` | `is_svg_file`, `inspect_svg`, `render_svg`, `MAX_SVG_BYTES`, `unsupported_features`, `EvaluatedFrame.picture_size` |
| Audio mixing & loudness inspection | `apps/mix/mix.blood`, `apps/mix/inspect.blood`, `apps/mix/speech.blood` | `mix_audio_plan`, `mix_pcm_clips`, `inspect_mix`, `AudioMixReport`, `measure_speech` |
| Export pipeline & linear encoder | `apps/encode/encoder.blood`, `apps/export/pipeline.blood`, `apps/export/readback.blood` | `Mp4Encoder`, `open_project_h264_mp4_encoder`, `run_static_export`, `run_timed_mp4_export`, `ReusableOffscreenTarget` |
| Library index, kinds, licences, publishing & the set that comes with the app | `pkg/doc/library.blood`, `pkg/doc/library_json.blood`, `pkg/doc/library_files.blood`, `pkg/doc/library_search.blood`, `apps/library_publish/check.blood`, `apps/library_publish/files.blood`, `apps/library_publish/publish.blood`, `apps/library_publish/bundle.blood`, `apps/zondad/library/starter.blood`, `packaging/starter_library.py` | `LibraryIndex`, `LibraryIndex.with_shipped`, `StarterLibrary`, `LibraryKind`, `LIBRARY_LICENCES`, `library_file_type`, `check_content`, `read_item_files`, `Plan`, `publish` |
| Localhost daemon auth, `Origin`/`Host`, path-traversal firewall & MCP server | `apps/zondad/security.blood`, `apps/zondad/discovery.blood`, `apps/zondad/routes.blood`, `apps/zondad/mcp/routes.blood`, `apps/zondad/mcp/tools.blood`, `apps/zondad/mcp/library.blood`, `pkg/doc/load.blood`, `pkg/doc/media_path.blood`, `pkg/doc/copy_doc_files.blood`, `pkg/doc/export_path.blood` | `Gate`, `Gate.check`, `write_discovery`, `MCP_PATH`, `Desk.use_tool`, `handle_mcp_library_search`, `sanitize_library_untrusted_text`, `verify_existing_child_within_root`, `resolve_project_asset_path`, `resolve_copy_doc_path`, `resolve_project_export_path` |
| What changed in a project & what each agent has seen (edit conflicts) | `apps/zondad/edit/seen.blood`, `apps/zondad/edit/objects.blood` | `ChangeLog`, `Watch`, `Sight`, `touched`, `things_beside`, `Session.changed` |
| ACP agent client & context | `pkg/acp/client.blood`, `pkg/acp/context.blood`, `pkg/acp/project_context.blood` | `AcpSession`, `ClientSessionContext`, `ActiveWorkspaceContext`, `RenderedSessionContext.assemble`, `project_session_guidance` |
| Client-side managed Bloodshot installer, updater & readiness probe (`#502`) | `apps/zondad/bloodshot/manifest.blood`, `apps/zondad/bloodshot/probe.blood`, `apps/zondad/bloodshot/installer.blood`, `apps/zondad/bloodshot/routes.blood`, `apps/zonda_ui/panels/settings/bloodshot.blood` | `parse_bloodshot_manifest`, `verify_linux_bloodshot_signature`, `resolve_bloodshot_for`, `managed_bloodshot_binary`, `bloodshot_runtime_availability`, `check_bloodshot_updates`, `install_or_update_bloodshot` |
| UI `Shell`/`Desk`/`Choice`, widget `probe.name` & headless UI inspection | `apps/zonda_ui/shell.blood`, `apps/zonda_ui/desk.blood`, `apps/zonda_ui/choice.blood`, `apps/probe/name.blood`, `apps/probe/stage.blood`, `vendor/blood/pkg/ui/inspect/tape.blood`, `vendor/blood/pkg/ui/inspect/audit.blood`, `vendor/blood/pkg/ui/inspect/layout_lint.blood` | `Shell`, `Desk`, `Choice`, `while_pointed`, `probe.name`, `probe.Stage`, `ui.FakeShell`, `audit_frame_panes`, `LayoutLintConfig` |

## PR review checklist

Judge design, boundaries, and threat model first; delegate mechanical checks (types, ownership, dead code, formatting, lints) to `tools/blood check`, `tools/blood lint`, and CI.

1. **Layer DAG & firewall**: package dependencies flow strictly downward (`docs/adr/0001-crate-dag-and-boundaries.md`); `apps/zonda_ui` never imports `zonda.engine`; pure `pkg/` packages never import UI, windowing, or C FFI without justification.
2. **Canonical ownership**: changes extend the single owner in the table above rather than adding parallel parsers, allowlists, path checks, or time math.
3. **Threat model** (`docs/agents/verification.md`): loopback-only bind, `0600` bearer token, `Host`/`Origin` validation, canonical path-traversal checks, bounded untrusted decoding (`@std.Json(deny_unknown_fields)`), WGSL only from the built-in effects or from an installed pack that `zonda.wgsl` checked, never from a project's own text (`#209`), and `media_open` instead of raw `avformat_open_input`.
4. **Domain & UI contracts**: exact `zonda.time.Ticks` for timed edits, non-destructive source media, Fluent `.ftl` copy (zero hardcoded display strings), preserved `probe.name` identifiers, and verified undo/redo parity.
5. **Verification & review stop**: targeted tests and required suites ran with built mocks; stop after at most 3 review rounds on mechanical nits unless a real correctness or security defect remains.
