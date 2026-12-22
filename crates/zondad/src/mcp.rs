use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use axum::Json;
use axum::body::Body;
use axum::extract::{Extension, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};
use zonda_acp::{
    AcpError, AgentHost, ApplyBrandKitHostRequest, ApplyCaptionStyleHostRequest,
    ApplyClipTransitionHostRequest, ApplyPlatformPresetHostRequest, ApplyShaderFilterHostRequest,
    AudioSynthRequest, AudioSynthResult, ConsolidateMediaHostRequest, CreateBrandKitHostRequest,
    CreateProjectHostRequest, CreateSnapshotHostRequest, DeleteProjectHostRequest,
    DescribeCommandsRequest, EvaluateCopyGuideHostRequest, ExportStartHostRequest, HostFuture,
    ImageGenRequest, ImageGenResult, ImportMediaHostRequest, InstantiateCopyTemplateHostRequest,
    ListPluginsRequest, MCP_TOOL_APPLY_BRAND_KIT, MCP_TOOL_APPLY_CAPTION_STYLE,
    MCP_TOOL_APPLY_CLIP_TRANSITION, MCP_TOOL_APPLY_PLATFORM_PRESET, MCP_TOOL_APPLY_SHADER_FILTER,
    MCP_TOOL_AUDIO_SYNTH, MCP_TOOL_CONSOLIDATE_MEDIA, MCP_TOOL_CREATE_BRAND_KIT,
    MCP_TOOL_CREATE_PROJECT, MCP_TOOL_CREATE_SNAPSHOT, MCP_TOOL_DELETE_PROJECT,
    MCP_TOOL_DESCRIBE_COMMANDS, MCP_TOOL_DISPATCH_TRANSACTION, MCP_TOOL_EVALUATE_COPY_GUIDE,
    MCP_TOOL_EXPORT_CANCEL, MCP_TOOL_EXPORT_START, MCP_TOOL_EXPORT_STATUS, MCP_TOOL_GENERATE_IMAGE,
    MCP_TOOL_IMPORT_MEDIA, MCP_TOOL_INPAINT_EDIT, MCP_TOOL_INSPECT_COPY_DOCS,
    MCP_TOOL_INSPECT_DELIVERABLE, MCP_TOOL_INSPECT_LAYOUT_DIAGNOSTICS, MCP_TOOL_INSPECT_PROJECT,
    MCP_TOOL_INSPECT_TRANSCRIPT, MCP_TOOL_INSTANTIATE_COPY_TEMPLATE, MCP_TOOL_LIST_PLUGINS,
    MCP_TOOL_LIST_PROJECTS, MCP_TOOL_LIST_SNAPSHOTS, MCP_TOOL_MATTE_SEGMENT,
    MCP_TOOL_MEDIA_JOB_CANCEL, MCP_TOOL_MEDIA_JOB_STATUS, MCP_TOOL_MEDIA_STATUS,
    MCP_TOOL_OPEN_PROJECT, MCP_TOOL_REDO, MCP_TOOL_RELINK_MEDIA, MCP_TOOL_RELOAD_PLUGINS,
    MCP_TOOL_RENDER_FRAME, MCP_TOOL_RESTORE_SNAPSHOT, MCP_TOOL_RUN_MEDIA_TOOL,
    MCP_TOOL_SWITCH_PROJECT, MCP_TOOL_TRANSCRIBE_MEDIA, MCP_TOOL_UNDO, MCP_TOOL_VIDEO_GEN,
    InspectLayoutDiagnosticsRequest, InspectLayoutDiagnosticsResult, MatteSegmentRequest,
    MatteSegmentResult, OpenProjectHostRequest, RelinkMediaHostRequest, RenderFrameRequest,
    RenderFrameResult, RenderFrameTarget, RestoreSnapshotHostRequest, SwitchProjectHostRequest,
    TranscribeMediaHostRequest, TurnSnapshotContext, VideoGenRequest, zonda_mcp_tool_descriptors,
};
use zonda_doc::{
    ASSETS_DIR_NAME, CompositionKind, EvaluatedFrame, EvaluatedScene, INTERNALS_DIR_NAME,
    MAX_COPY_DOC_BYTES, ParseLimits, ShaderParamValue, eval_deliverable_at, eval_deliverable_pages,
    read_bounded_file, read_copy_doc, read_copy_docs, resolve_project_asset_path,
    resolve_smart_media_path, sha256_bytes, sha256_file, validate_copy_doc_path,
    validate_identifier, validate_no_traversal, verify_existing_child_within_root, write_atomic,
};
use zonda_media::{ColorRange, ColorSpace, decode_frame_at};
use zonda_plugin::{
    DEFAULT_MAX_PLUGIN_MANIFEST_BYTES, MAX_BRAND_KIT_COLORS, MAX_BRAND_KIT_FONT_SIZES,
    MAX_BRAND_KIT_FONTS, MAX_BRAND_LOGO_PATH_BYTES, MAX_BRAND_VOICE_NOTES_BYTES, SafeZoneGuides,
    ShaderFilterTarget, read_applied_platform_preset,
};
use zonda_engine::EngineError;
use zonda_proto::{
    DocumentDiff, InpaintEditRequest, LayoutDiagnosticReport, LayoutDiagnosticsConfig,
    NormalizedZoneRect, ProtoError, SafeZoneBounds, Transaction,
    evaluate_frame_layout_diagnostics_with_captions,
    evaluate_scene_layout_diagnostics_with_captions, validate_snapshot_id,
};
use zonda_render::{
    GuideOverlayConfig, OffscreenGpu, ProjectFonts, SceneRenderer, Yuv420pPlaneData, YuvColorRange,
    YuvColorSpace, decode_png_bytes, encode_png_bytes, measure_caption, measure_text,
    yuv_layer_cache_key,
};
use zonda_time::Ticks;

use crate::error::DaemonError;
use crate::media_job::run_audio_synth_for_state;
use crate::protocol::{
    InpaintMediaJobRequest, MatteSegmentJobStartRequest, MediaJobStartRequest,
    VideoGenStartRequest,
};
use crate::security::RequestAuth;
use crate::server::{
    ApiError, AppState, read_bounded_body_json, run_image_gen_for_state,
    start_inpaint_job_for_state, start_matte_segment_job_for_state, start_media_job_for_state,
    start_video_gen_for_state,
};

/// Loopback HTTP path serving Zonda's token-gated Streamable HTTP MCP server.
pub const MCP_ENDPOINT_PATH: &str = "/v1/mcp";

const MCP_PROTOCOL_VERSION: &str = "2025-03-26";
const TRANSCRIPTS_SUBDIR: &str = "transcripts";
const CACHE_DIR_NAME: &str = "cache";
const QA_CACHE_DIR_NAME: &str = "qa";
const MAX_TRANSCRIPT_FILES: usize = 64;
const TRANSCRIPT_EXTENSIONS: [&str; 5] = ["json", "srt", "vtt", "txt", "md"];
const MAX_INLINE_MCP_PNG_BYTES: usize = 2 * 1024 * 1024;
const MAX_QA_SLUG_CHARS: usize = 48;

static QA_RENDER_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Concrete [`AgentHost`] implementation owned by L5 `zondad` (ADR-0001 §3), preventing any
/// `zondad <-> zonda-acp` dependency cycle while backing Zonda's token-gated MCP server.
#[derive(Clone)]
pub struct DaemonAgentHost {
    state: AppState,
}

impl std::fmt::Debug for DaemonAgentHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DaemonAgentHost").finish_non_exhaustive()
    }
}

impl DaemonAgentHost {
    pub(crate) fn new(state: AppState) -> Self {
        Self { state }
    }
}

impl AgentHost for DaemonAgentHost {
    fn inspect_project<'a>(&'a self, project_dir: &'a Path) -> HostFuture<'a, Value> {
        Box::pin(async move {
            let raw = project_dir.to_string_lossy();
            let (canonical_dir, session_lock) = self
                .state
                .get_or_open_session(&raw)
                .await
                .map_err(map_daemon_error)?;
            let mut session = session_lock.lock().await;
            self.state
                .reload_session_and_notify(&canonical_dir, &mut session)
                .map_err(map_daemon_error)?;

            let copy_doc_paths: Vec<String> = session.engine.copy_docs().keys().cloned().collect();
            let payload = json!({
                "project_dir": canonical_dir.to_string_lossy(),
                "revision": session.engine.revision(),
                "can_undo": session.engine.can_undo(),
                "can_redo": session.engine.can_redo(),
                "copy_docs": copy_doc_paths,
                "project": session.engine.project(),
            });
            Ok(payload)
        })
    }

    fn inspect_deliverable<'a>(
        &'a self,
        project_dir: &'a Path,
        deliverable_id: &'a str,
    ) -> HostFuture<'a, Value> {
        Box::pin(async move {
            validate_identifier(deliverable_id, "deliverable_id").map_err(|err| {
                AcpError::HostRejected {
                    reason: err.to_string(),
                }
            })?;
            let raw = project_dir.to_string_lossy();
            let (canonical_dir, session_lock) = self
                .state
                .get_or_open_session(&raw)
                .await
                .map_err(map_daemon_error)?;
            let mut session = session_lock.lock().await;
            self.state
                .reload_session_and_notify(&canonical_dir, &mut session)
                .map_err(map_daemon_error)?;

            let project = session.engine.project();
            let Some(deliverable) = project.deliverables.get(deliverable_id) else {
                return Err(AcpError::HostNotFound {
                    reason: format!("deliverable `{deliverable_id}` not found"),
                });
            };
            let composition = project.compositions.get(&deliverable.composition_id);
            let copy_doc_paths: Vec<String> = session.engine.copy_docs().keys().cloned().collect();

            Ok(json!({
                "project_dir": canonical_dir.to_string_lossy(),
                "revision": session.engine.revision(),
                "deliverable": deliverable,
                "composition": composition,
                "copy_docs": copy_doc_paths,
            }))
        })
    }

    fn inspect_copy_docs<'a>(
        &'a self,
        project_dir: &'a Path,
        path: Option<&'a str>,
    ) -> HostFuture<'a, Value> {
        Box::pin(async move {
            let raw = project_dir.to_string_lossy();
            let (canonical_dir, session_lock) = self
                .state
                .get_or_open_session(&raw)
                .await
                .map_err(map_daemon_error)?;
            let mut session = session_lock.lock().await;
            self.state
                .reload_session_and_notify(&canonical_dir, &mut session)
                .map_err(map_daemon_error)?;
            drop(session);

            let docs_json = match path {
                Some(raw_rel) => {
                    let normalized =
                        validate_copy_doc_path(raw_rel).map_err(|err| AcpError::HostRejected {
                            reason: err.to_string(),
                        })?;
                    let content =
                        read_copy_doc(&canonical_dir, &normalized).map_err(|err| match &err {
                            zonda_doc::DocError::Io { source, .. }
                                if source.kind() == std::io::ErrorKind::NotFound =>
                            {
                                AcpError::HostNotFound {
                                    reason: format!("Copy Doc `{normalized}` not found"),
                                }
                            }
                            _ => AcpError::HostRejected {
                                reason: err.to_string(),
                            },
                        })?;
                    vec![copy_doc_json(&normalized, &content)]
                }
                None => {
                    let docs =
                        read_copy_docs(&canonical_dir).map_err(|err| AcpError::HostRejected {
                            reason: err.to_string(),
                        })?;
                    docs.into_iter()
                        .map(|(rel, content)| copy_doc_json(&rel, &content))
                        .collect()
                }
            };

            Ok(json!({
                "project_dir": canonical_dir.to_string_lossy(),
                "docs": docs_json,
            }))
        })
    }

    fn inspect_transcript<'a>(
        &'a self,
        project_dir: &'a Path,
        media_id: Option<&'a str>,
        path: Option<&'a str>,
    ) -> HostFuture<'a, Value> {
        Box::pin(async move {
            if let Some(mid) = media_id {
                validate_identifier(mid, "media_id").map_err(|err| AcpError::HostRejected {
                    reason: err.to_string(),
                })?;
            }
            let raw = project_dir.to_string_lossy();
            let (canonical_dir, session_lock) = self
                .state
                .get_or_open_session(&raw)
                .await
                .map_err(map_daemon_error)?;
            let mut session = session_lock.lock().await;
            self.state
                .reload_session_and_notify(&canonical_dir, &mut session)
                .map_err(map_daemon_error)?;
            drop(session);

            let transcripts = load_transcripts(&canonical_dir, media_id, path)?;
            Ok(json!({
                "project_dir": canonical_dir.to_string_lossy(),
                "transcripts": transcripts,
            }))
        })
    }

    fn dispatch_transaction<'a>(
        &'a self,
        project_dir: &'a Path,
        transaction: Transaction,
        turn_context: Option<TurnSnapshotContext>,
    ) -> HostFuture<'a, DocumentDiff> {
        Box::pin(async move {
            transaction
                .validate()
                .map_err(|err| AcpError::HostRejected {
                    reason: err.to_string(),
                })?;

            let raw = project_dir.to_string_lossy();
            let (canonical_dir, session_lock) = self
                .state
                .get_or_open_session(&raw)
                .await
                .map_err(map_daemon_error)?;

            let mut session = session_lock.lock().await;
            self.state
                .reload_session_and_notify(&canonical_dir, &mut session)
                .map_err(map_daemon_error)?;

            let diff = crate::tx_commit::commit_with_turn_context(
                &self.state,
                &canonical_dir,
                &mut session,
                transaction,
                turn_context.as_ref(),
            )
            .await
            .map_err(map_daemon_error)?;
            drop(session);

            Ok(diff)
        })
    }

    fn run_media_tool<'a>(
        &'a self,
        project_dir: &'a Path,
        tool_name: &'a str,
        args: Value,
    ) -> HostFuture<'a, Value> {
        Box::pin(async move {
            let raw = project_dir.to_string_lossy();
            let (canonical_dir, session_lock) = self
                .state
                .get_or_open_session(&raw)
                .await
                .map_err(map_daemon_error)?;
            let mut session = session_lock.lock().await;
            self.state
                .reload_session_and_notify(&canonical_dir, &mut session)
                .map_err(map_daemon_error)?;
            let media_map = session.engine.project().media.clone();
            drop(session);

            match tool_name {
                "list_media" => {
                    let mut items = Vec::with_capacity(media_map.len());
                    for media in media_map.values() {
                        let exists = resolve_smart_media_path(&canonical_dir, media)
                            .is_ok_and(|p| p.is_file());
                        items.push(json!({
                            "id": media.id,
                            "kind": media.kind,
                            "storage": media.storage,
                            "asset_path": media.asset_path,
                            "size_bytes": media.size_bytes,
                            "width": media.width,
                            "height": media.height,
                            "sha256": media.sha256,
                            "exists": exists,
                        }));
                    }
                    Ok(json!({
                        "project_dir": canonical_dir.to_string_lossy(),
                        "tool": "list_media",
                        "media": items,
                    }))
                }
                "verify_media" => {
                    let filter_id = args.get("media_id").and_then(Value::as_str);
                    if let Some(mid) = filter_id {
                        validate_identifier(mid, "args.media_id").map_err(|err| {
                            AcpError::HostRejected {
                                reason: err.to_string(),
                            }
                        })?;
                    }
                    let mut results = Vec::new();
                    let mut all_verified = true;

                    let targets: Vec<&zonda_doc::SmartMedia> = match filter_id {
                        Some(mid) => {
                            let Some(item) = media_map.get(mid) else {
                                return Err(AcpError::HostNotFound {
                                    reason: format!("Smart Media `{mid}` not found"),
                                });
                            };
                            vec![item]
                        }
                        None => media_map.values().collect(),
                    };

                    for media in targets {
                        match resolve_smart_media_path(&canonical_dir, media) {
                            Ok(resolved_path) => {
                                let actual_sha = sha256_file(&resolved_path).map_err(|err| {
                                    AcpError::HostRejected {
                                        reason: err.to_string(),
                                    }
                                })?;
                                let matched = actual_sha == media.sha256;
                                if !matched {
                                    all_verified = false;
                                }
                                results.push(json!({
                                    "media_id": media.id,
                                    "exists": true,
                                    "checksum_match": matched,
                                    "expected_sha256": media.sha256,
                                    "actual_sha256": actual_sha,
                                }));
                            }
                            Err(err) => {
                                all_verified = false;
                                results.push(json!({
                                    "media_id": media.id,
                                    "exists": false,
                                    "checksum_match": false,
                                    "error": err.to_string(),
                                }));
                            }
                        }
                    }

                    Ok(json!({
                        "project_dir": canonical_dir.to_string_lossy(),
                        "tool": "verify_media",
                        "verified": all_verified,
                        "results": results,
                    }))
                }
                "probe_media" => {
                    let Some(mid) = args.get("media_id").and_then(Value::as_str) else {
                        return Err(AcpError::HostRejected {
                            reason: "probe_media requires string `args.media_id`".to_string(),
                        });
                    };
                    validate_identifier(mid, "args.media_id").map_err(|err| {
                        AcpError::HostRejected {
                            reason: err.to_string(),
                        }
                    })?;
                    let Some(media) = media_map.get(mid) else {
                        return Err(AcpError::HostNotFound {
                            reason: format!("Smart Media `{mid}` not found"),
                        });
                    };
                    let resolved =
                        resolve_smart_media_path(&canonical_dir, media).map_err(|err| {
                            AcpError::HostRejected {
                                reason: err.to_string(),
                            }
                        })?;
                    let actual_bytes =
                        fs::metadata(&resolved).map(|m| m.len()).map_err(|source| {
                            AcpError::Io {
                                path: resolved.clone(),
                                source,
                            }
                        })?;
                    let actual_sha =
                        sha256_file(&resolved).map_err(|err| AcpError::HostRejected {
                            reason: err.to_string(),
                        })?;
                    Ok(json!({
                        "project_dir": canonical_dir.to_string_lossy(),
                        "tool": "probe_media",
                        "media": media,
                        "disk_bytes": actual_bytes,
                        "checksum_match": actual_sha == media.sha256,
                    }))
                }
                "transcribe_media" => {
                    let request: TranscribeMediaHostRequest =
                        serde_json::from_value(if args.is_null() {
                            json!({})
                        } else {
                            args
                        })
                        .map_err(|err| AcpError::HostRejected {
                            reason: format!("invalid transcribe_media args: {err}"),
                        })?;
                    crate::mcp_media_export::transcribe_media_tool(
                        &self.state,
                        &canonical_dir,
                        &request.composition_id,
                        request.media_id.as_deref(),
                        request.source_path.as_deref(),
                        &request.language,
                        request.tool_id.as_deref(),
                        request.model_path.as_deref(),
                        None,
                    )
                    .await
                    .map_err(map_daemon_error)
                }
                "start_media_job" => {
                    let tool_id = args
                        .get("tool_id")
                        .and_then(Value::as_str)
                        .ok_or_else(|| AcpError::HostRejected {
                            reason: "start_media_job requires string `args.tool_id`".to_string(),
                        })?
                        .to_string();
                    let params: BTreeMap<String, Value> = match args.get("params") {
                        None | Some(Value::Null) => BTreeMap::new(),
                        Some(Value::Object(map)) => {
                            map.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
                        }
                        Some(_) => {
                            return Err(AcpError::HostRejected {
                                reason: "start_media_job `args.params` must be a JSON object"
                                    .to_string(),
                            });
                        }
                    };
                    let media_id = args
                        .get("media_id")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned);
                    let req = MediaJobStartRequest {
                        project_dir: canonical_dir.to_string_lossy().into_owned(),
                        tool_id,
                        params,
                        media_id,
                        config_dir: None,
                    };
                    let resp = start_media_job_for_state(&self.state, &req)
                        .await
                        .map_err(map_daemon_error)?;
                    serde_json::to_value(resp)
                        .map_err(|source| AcpError::MalformedJson { source })
                }
                "image_gen" => {
                    if !args.is_object() {
                        return Err(AcpError::HostRejected {
                            reason: "image_gen args must be a JSON object".to_string(),
                        });
                    }
                    let request: ImageGenRequest =
                        serde_json::from_value(args).map_err(|err| AcpError::HostRejected {
                            reason: format!("invalid image_gen args: {err}"),
                        })?;
                    request.validate().map_err(|err| AcpError::HostRejected {
                        reason: err.to_string(),
                    })?;
                    let res = self.generate_image(project_dir, request, None).await?;
                    serde_json::to_value(res).map_err(|source| AcpError::MalformedJson { source })
                }
                other => Err(AcpError::HostRejected {
                    reason: format!(
                        "unsupported media tool `{other}` (expected list_media, verify_media, probe_media, transcribe_media, start_media_job, or image_gen)"
                    ),
                }),
            }
        })
    }

    fn reload_plugins<'a>(&'a self, project_dir: Option<&'a Path>) -> HostFuture<'a, Value> {
        Box::pin(async move {
            let response = crate::mcp_plugins::load_plugins_response(
                &self.state,
                project_dir,
                None,
                true,
            )
            .await
            .map_err(map_daemon_error)?;
            serde_json::to_value(response).map_err(|source| AcpError::MalformedJson { source })
        })
    }

    fn describe_commands<'a>(&'a self, request: DescribeCommandsRequest) -> HostFuture<'a, Value> {
        Box::pin(async move {
            Ok(crate::context::describe_commands_payload(
                request.filter.as_deref(),
            ))
        })
    }

    fn list_plugins<'a>(
        &'a self,
        project_dir: Option<&'a Path>,
        request: ListPluginsRequest,
    ) -> HostFuture<'a, Value> {
        Box::pin(async move {
            crate::mcp_plugins::list_plugins_tool(&self.state, project_dir, request.kind.as_deref())
                .await
                .map_err(map_daemon_error)
        })
    }

    fn apply_brand_kit<'a>(
        &'a self,
        project_dir: &'a Path,
        request: ApplyBrandKitHostRequest,
        turn_context: Option<TurnSnapshotContext>,
    ) -> HostFuture<'a, Value> {
        Box::pin(async move {
            crate::mcp_plugins::apply_brand_kit_tool(
                &self.state,
                project_dir,
                &request.brand_kit_id,
                turn_context.as_ref(),
            )
            .await
            .map_err(map_daemon_error)
        })
    }

    fn create_brand_kit<'a>(
        &'a self,
        project_dir: &'a Path,
        request: CreateBrandKitHostRequest,
    ) -> HostFuture<'a, Value> {
        Box::pin(async move {
            crate::mcp_plugins::create_brand_kit_tool(&self.state, project_dir, request)
                .await
                .map_err(map_daemon_error)
        })
    }

    fn apply_platform_preset<'a>(
        &'a self,
        project_dir: &'a Path,
        request: ApplyPlatformPresetHostRequest,
        turn_context: Option<TurnSnapshotContext>,
    ) -> HostFuture<'a, Value> {
        Box::pin(async move {
            crate::mcp_plugins::apply_platform_preset_tool(
                &self.state,
                project_dir,
                &request.composition_id,
                &request.preset_id,
                turn_context.as_ref(),
            )
            .await
            .map_err(map_daemon_error)
        })
    }

    fn apply_caption_style<'a>(
        &'a self,
        project_dir: &'a Path,
        request: ApplyCaptionStyleHostRequest,
        turn_context: Option<TurnSnapshotContext>,
    ) -> HostFuture<'a, Value> {
        Box::pin(async move {
            crate::mcp_plugins::apply_caption_style_tool(
                &self.state,
                project_dir,
                &request.composition_id,
                &request.track_id,
                &request.preset_id,
                request.clip_ids.as_deref(),
                turn_context.as_ref(),
            )
            .await
            .map_err(map_daemon_error)
        })
    }

    fn apply_shader_filter<'a>(
        &'a self,
        project_dir: &'a Path,
        request: ApplyShaderFilterHostRequest,
        turn_context: Option<TurnSnapshotContext>,
    ) -> HostFuture<'a, Value> {
        Box::pin(async move {
            let target: ShaderFilterTarget =
                serde_json::from_value(request.target).map_err(|err| AcpError::HostRejected {
                    reason: format!("invalid shader filter target: {err}"),
                })?;
            let params: BTreeMap<String, ShaderParamValue> =
                serde_json::from_value(if request.params.is_null() {
                    json!({})
                } else {
                    request.params
                })
                .map_err(|err| AcpError::HostRejected {
                    reason: format!("invalid shader filter params: {err}"),
                })?;
            crate::mcp_plugins::apply_shader_filter_tool(
                &self.state,
                project_dir,
                &request.shader_id,
                target,
                request.binding_id.as_deref(),
                params,
                turn_context.as_ref(),
            )
            .await
            .map_err(map_daemon_error)
        })
    }

    fn apply_clip_transition<'a>(
        &'a self,
        project_dir: &'a Path,
        request: ApplyClipTransitionHostRequest,
        turn_context: Option<TurnSnapshotContext>,
    ) -> HostFuture<'a, Value> {
        Box::pin(async move {
            let params: BTreeMap<String, ShaderParamValue> =
                serde_json::from_value(if request.params.is_null() {
                    json!({})
                } else {
                    request.params
                })
                .map_err(|err| AcpError::HostRejected {
                    reason: format!("invalid clip transition params: {err}"),
                })?;
            crate::mcp_plugins::apply_clip_transition_tool(
                &self.state,
                project_dir,
                &request.shader_id,
                &request.composition_id,
                &request.from_track_id,
                &request.from_clip_id,
                &request.to_track_id,
                &request.to_clip_id,
                request.transition_id.as_deref(),
                params,
                turn_context.as_ref(),
            )
            .await
            .map_err(map_daemon_error)
        })
    }

    fn instantiate_copy_template<'a>(
        &'a self,
        project_dir: &'a Path,
        request: InstantiateCopyTemplateHostRequest,
        turn_context: Option<TurnSnapshotContext>,
    ) -> HostFuture<'a, Value> {
        Box::pin(async move {
            crate::mcp_plugins::instantiate_copy_template_tool(
                &self.state,
                project_dir,
                &request.deliverable_id,
                &request.template_id,
                request.copy_doc_id.as_deref(),
                request.title.as_deref(),
                request.path.as_deref(),
                request.language.as_deref(),
                request.overwrite_existing,
                turn_context.as_ref(),
            )
            .await
            .map_err(map_daemon_error)
        })
    }

    fn evaluate_copy_guide<'a>(
        &'a self,
        project_dir: Option<&'a Path>,
        request: EvaluateCopyGuideHostRequest,
    ) -> HostFuture<'a, Value> {
        Box::pin(async move {
            crate::mcp_plugins::evaluate_copy_guide_tool(
                &self.state,
                project_dir,
                request.deliverable_id.as_deref(),
                request.copy_doc_id.as_deref(),
                request.copy_doc_path.as_deref(),
                request.content.as_deref(),
                request.platform_id.as_deref(),
            )
            .await
            .map_err(map_daemon_error)
        })
    }

    fn transcribe_media<'a>(
        &'a self,
        project_dir: &'a Path,
        request: TranscribeMediaHostRequest,
        turn_context: Option<TurnSnapshotContext>,
    ) -> HostFuture<'a, Value> {
        Box::pin(async move {
            crate::mcp_media_export::transcribe_media_tool(
                &self.state,
                project_dir,
                &request.composition_id,
                request.media_id.as_deref(),
                request.source_path.as_deref(),
                &request.language,
                request.tool_id.as_deref(),
                request.model_path.as_deref(),
                turn_context.as_ref(),
            )
            .await
            .map_err(map_daemon_error)
        })
    }

    fn import_media<'a>(
        &'a self,
        project_dir: &'a Path,
        request: ImportMediaHostRequest,
        turn_context: Option<TurnSnapshotContext>,
    ) -> HostFuture<'a, Value> {
        Box::pin(async move {
            crate::mcp_media_export::import_media_tool(
                &self.state,
                project_dir,
                &request.source_path,
                request.media_id.as_deref(),
                turn_context.as_ref(),
            )
            .await
            .map_err(map_daemon_error)
        })
    }

    fn media_status<'a>(&'a self, project_dir: &'a Path) -> HostFuture<'a, Value> {
        Box::pin(async move {
            crate::mcp_media_export::media_status_tool(&self.state, project_dir)
                .await
                .map_err(map_daemon_error)
        })
    }

    fn relink_media<'a>(
        &'a self,
        project_dir: &'a Path,
        request: RelinkMediaHostRequest,
        turn_context: Option<TurnSnapshotContext>,
    ) -> HostFuture<'a, Value> {
        Box::pin(async move {
            crate::mcp_media_export::relink_media_tool(
                &self.state,
                project_dir,
                &request.media_id,
                &request.new_source_path,
                turn_context.as_ref(),
            )
            .await
            .map_err(map_daemon_error)
        })
    }

    fn consolidate_media<'a>(
        &'a self,
        project_dir: &'a Path,
        request: ConsolidateMediaHostRequest,
        turn_context: Option<TurnSnapshotContext>,
    ) -> HostFuture<'a, Value> {
        Box::pin(async move {
            crate::mcp_media_export::consolidate_media_tool(
                &self.state,
                project_dir,
                request.media_id.as_deref(),
                turn_context.as_ref(),
            )
            .await
            .map_err(map_daemon_error)
        })
    }

    fn export_start<'a>(
        &'a self,
        project_dir: &'a Path,
        request: ExportStartHostRequest,
    ) -> HostFuture<'a, Value> {
        Box::pin(async move {
            crate::mcp_media_export::export_start_tool(
                &self.state,
                project_dir,
                &request.deliverable_id,
                request.format.as_deref(),
                request.output_name.as_deref(),
            )
            .await
            .map_err(map_daemon_error)
        })
    }

    fn export_status<'a>(
        &'a self,
        project_dir: &'a Path,
        job_id: Option<&'a str>,
    ) -> HostFuture<'a, Value> {
        Box::pin(async move {
            crate::mcp_media_export::export_status_tool(&self.state, project_dir, job_id)
                .await
                .map_err(map_daemon_error)
        })
    }

    fn export_cancel<'a>(
        &'a self,
        project_dir: &'a Path,
        job_id: &'a str,
    ) -> HostFuture<'a, Value> {
        Box::pin(async move {
            crate::mcp_media_export::export_cancel_tool(&self.state, project_dir, job_id)
                .await
                .map_err(map_daemon_error)
        })
    }

    fn undo<'a>(
        &'a self,
        project_dir: &'a Path,
        turn_context: Option<TurnSnapshotContext>,
    ) -> HostFuture<'a, Value> {
        Box::pin(async move {
            crate::mcp_history::undo_tool(&self.state, project_dir, turn_context.as_ref())
                .await
                .map_err(map_daemon_error)
        })
    }

    fn redo<'a>(
        &'a self,
        project_dir: &'a Path,
        turn_context: Option<TurnSnapshotContext>,
    ) -> HostFuture<'a, Value> {
        Box::pin(async move {
            crate::mcp_history::redo_tool(&self.state, project_dir, turn_context.as_ref())
                .await
                .map_err(map_daemon_error)
        })
    }

    fn list_snapshots<'a>(&'a self, project_dir: &'a Path) -> HostFuture<'a, Value> {
        Box::pin(async move {
            crate::mcp_history::list_snapshots_tool(&self.state, project_dir)
                .await
                .map_err(map_daemon_error)
        })
    }

    fn create_snapshot<'a>(
        &'a self,
        project_dir: &'a Path,
        request: CreateSnapshotHostRequest,
    ) -> HostFuture<'a, Value> {
        Box::pin(async move {
            crate::mcp_history::create_snapshot_tool(
                &self.state,
                project_dir,
                request.label.as_deref(),
            )
            .await
            .map_err(map_daemon_error)
        })
    }

    fn restore_snapshot<'a>(
        &'a self,
        project_dir: &'a Path,
        request: RestoreSnapshotHostRequest,
        turn_context: Option<TurnSnapshotContext>,
    ) -> HostFuture<'a, Value> {
        Box::pin(async move {
            crate::mcp_history::restore_snapshot_tool(
                &self.state,
                project_dir,
                &request.snapshot_id,
                turn_context.as_ref(),
            )
            .await
            .map_err(map_daemon_error)
        })
    }

    fn list_projects<'a>(&'a self) -> HostFuture<'a, Value> {
        Box::pin(async move {
            crate::mcp_projects::list_projects_tool(&self.state)
                .await
                .map_err(map_daemon_error)
        })
    }

    fn create_project<'a>(&'a self, request: CreateProjectHostRequest) -> HostFuture<'a, Value> {
        Box::pin(async move {
            crate::mcp_projects::create_project_tool(&self.state, &request.name)
                .await
                .map_err(map_daemon_error)
        })
    }

    fn open_project<'a>(&'a self, request: OpenProjectHostRequest) -> HostFuture<'a, Value> {
        Box::pin(async move {
            crate::mcp_projects::open_project_tool(&self.state, &request.project_dir)
                .await
                .map_err(map_daemon_error)
        })
    }

    fn switch_project<'a>(&'a self, request: SwitchProjectHostRequest) -> HostFuture<'a, Value> {
        Box::pin(async move {
            crate::mcp_projects::switch_project_tool(&self.state, &request.project_dir)
                .await
                .map_err(map_daemon_error)
        })
    }

    fn delete_project<'a>(&'a self, request: DeleteProjectHostRequest) -> HostFuture<'a, Value> {
        Box::pin(async move {
            crate::mcp_projects::delete_project_tool(
                &self.state,
                &request.project_dir,
                &request.confirm_title,
            )
            .await
            .map_err(map_daemon_error)
        })
    }

    fn inspect_layout_diagnostics<'a>(
        &'a self,
        project_dir: &'a Path,
        request: InspectLayoutDiagnosticsRequest,
    ) -> HostFuture<'a, InspectLayoutDiagnosticsResult> {
        Box::pin(async move {
            validate_render_deliverable_id(&request.deliverable_id)?;

            let raw = project_dir.to_string_lossy();
            let (canonical_dir, session_lock) = self
                .state
                .get_or_open_session(&raw)
                .await
                .map_err(map_daemon_error)?;
            let mut session = session_lock.lock().await;
            self.state
                .reload_session_and_notify(&canonical_dir, &mut session)
                .map_err(map_daemon_error)?;
            let project = session.engine.project().clone();
            drop(session);

            let deliverable_id = request.deliverable_id;
            let target = request.target;
            let (composition_id, eval_target) =
                evaluate_deliverable_render_target(&project, &deliverable_id, target)?;

            tokio::task::spawn_blocking(move || {
                let fonts = ProjectFonts::load(&canonical_dir, &project);
                let report = compute_target_layout_diagnostics(
                    &project,
                    &composition_id,
                    &eval_target,
                    &fonts,
                )?;
                Ok(InspectLayoutDiagnosticsResult {
                    project_dir: canonical_dir.to_string_lossy().into_owned(),
                    deliverable_id,
                    composition_id,
                    target,
                    width: report.canvas_width,
                    height: report.canvas_height,
                    diagnostics: report.diagnostics,
                    truncated: report.truncated,
                    total_count: report.total_count,
                })
            })
            .await
            .map_err(|err| AcpError::HostRejected {
                reason: format!("inspect_layout_diagnostics worker task failed: {err}"),
            })?
        })
    }

    fn media_job_status<'a>(
        &'a self,
        project_dir: &'a Path,
        job_id: Option<&'a str>,
    ) -> HostFuture<'a, Value> {
        Box::pin(async move {
            let raw = project_dir.to_string_lossy();
            let (canonical_dir, _) = self
                .state
                .get_or_open_session(&raw)
                .await
                .map_err(map_daemon_error)?;
            match job_id {
                Some(id) => {
                    let resp = self
                        .state
                        .media_jobs
                        .get_job(&canonical_dir, id)
                        .map_err(map_daemon_error)?;
                    serde_json::to_value(resp).map_err(|source| AcpError::MalformedJson { source })
                }
                None => {
                    let resp = self.state.media_jobs.list_jobs(&canonical_dir);
                    serde_json::to_value(resp).map_err(|source| AcpError::MalformedJson { source })
                }
            }
        })
    }

    fn media_job_cancel<'a>(
        &'a self,
        project_dir: &'a Path,
        job_id: &'a str,
    ) -> HostFuture<'a, Value> {
        Box::pin(async move {
            let raw = project_dir.to_string_lossy();
            let (canonical_dir, _) = self
                .state
                .get_or_open_session(&raw)
                .await
                .map_err(map_daemon_error)?;
            let resp = self
                .state
                .media_jobs
                .cancel_job(&canonical_dir, job_id, &self.state.ws_tx)
                .map_err(map_daemon_error)?;
            serde_json::to_value(resp).map_err(|source| AcpError::MalformedJson { source })
        })
    }

    fn generate_image<'a>(
        &'a self,
        project_dir: &'a Path,
        request: ImageGenRequest,
        turn_context: Option<TurnSnapshotContext>,
    ) -> HostFuture<'a, ImageGenResult> {
        Box::pin(async move {
            request.validate().map_err(|err| AcpError::HostRejected {
                reason: err.to_string(),
            })?;
            run_image_gen_for_state(&self.state, project_dir, request, turn_context, None)
                .await
                .map_err(map_daemon_error)
        })
    }

    fn matte_segment<'a>(
        &'a self,
        project_dir: &'a Path,
        request: MatteSegmentRequest,
        turn_context: Option<TurnSnapshotContext>,
    ) -> HostFuture<'a, MatteSegmentResult> {
        Box::pin(async move {
            request.validate().map_err(|err| AcpError::HostRejected {
                reason: err.to_string(),
            })?;
            let daemon_req = MatteSegmentJobStartRequest {
                project_dir: project_dir.to_string_lossy().into_owned(),
                asset_id: request.asset_id,
                composition_id: request.composition_id,
                page_id: request.page_id,
                layer_id: request.layer_id,
                tool_id: request.tool_id,
                foreground_hint: request.foreground_hint,
                apply_mode: request.apply_mode,
                config_dir: None,
            };
            let (_started, completion_rx) =
                start_matte_segment_job_for_state(&self.state, &daemon_req, turn_context)
                    .await
                    .map_err(map_daemon_error)?;
            let outcome = completion_rx.await.map_err(|_| AcpError::HostRejected {
                reason: "matte_segment worker terminated before returning a result".to_string(),
            })?;
            outcome.map_err(map_daemon_error)
        })
    }

    fn audio_synth<'a>(
        &'a self,
        project_dir: &'a Path,
        request: AudioSynthRequest,
        turn_context: Option<TurnSnapshotContext>,
    ) -> HostFuture<'a, AudioSynthResult> {
        Box::pin(async move {
            let raw = project_dir.to_string_lossy();
            let resp = run_audio_synth_for_state(&self.state, &raw, request, None, turn_context)
                .await
                .map_err(map_daemon_error)?;
            Ok(resp.result)
        })
    }

    fn video_gen<'a>(
        &'a self,
        project_dir: &'a Path,
        request: VideoGenRequest,
        turn_context: Option<TurnSnapshotContext>,
    ) -> HostFuture<'a, Value> {
        Box::pin(async move {
            let req = VideoGenStartRequest {
                project_dir: project_dir.to_string_lossy().into_owned(),
                request,
                config_dir: None,
            };
            let resp = start_video_gen_for_state(&self.state, &req, turn_context)
                .await
                .map_err(map_daemon_error)?;
            serde_json::to_value(resp).map_err(|source| AcpError::MalformedJson { source })
        })
    }

    fn inpaint_edit<'a>(
        &'a self,
        project_dir: &'a Path,
        request: InpaintEditRequest,
        turn_context: Option<TurnSnapshotContext>,
    ) -> HostFuture<'a, Value> {
        Box::pin(async move {
            let req = InpaintMediaJobRequest {
                project_dir: project_dir.to_string_lossy().into_owned(),
                request,
                config_dir: None,
            };
            let resp = start_inpaint_job_for_state(&self.state, &req, turn_context)
                .await
                .map_err(map_daemon_error)?;
            serde_json::to_value(resp).map_err(|source| AcpError::MalformedJson { source })
        })
    }

    fn render_frame<'a>(
        &'a self,
        project_dir: &'a Path,
        request: RenderFrameRequest,
    ) -> HostFuture<'a, RenderFrameResult> {
        Box::pin(async move {
            validate_render_deliverable_id(&request.deliverable_id)?;

            let raw = project_dir.to_string_lossy();
            let (canonical_dir, session_lock) = self
                .state
                .get_or_open_session(&raw)
                .await
                .map_err(map_daemon_error)?;
            let mut session = session_lock.lock().await;
            self.state
                .reload_session_and_notify(&canonical_dir, &mut session)
                .map_err(map_daemon_error)?;
            let (validated_snapshot_key, project) =
                if let Some(raw_snap_id) = request.snapshot_id.as_deref() {
                    let valid_id =
                        validate_snapshot_id(raw_snap_id).map_err(|err| AcpError::HostRejected {
                            reason: err.to_string(),
                        })?;
                    let loaded = session.engine.load_snapshot(valid_id).map_err(|err| match err {
                        EngineError::SnapshotNotFound { snapshot_id } => AcpError::HostNotFound {
                            reason: format!("snapshot `{snapshot_id}` not found"),
                        },
                        other => AcpError::HostRejected {
                            reason: other.to_string(),
                        },
                    })?;
                    (
                        Some((valid_id.to_string(), loaded.metadata.payload_sha256)),
                        loaded.project,
                    )
                } else {
                    (None, session.engine.project().clone())
                };
            drop(session);

            let (composition_id, eval_target) = evaluate_deliverable_render_target(
                &project,
                &request.deliverable_id,
                request.target,
            )?;

            let guides = if request.show_safe_zones {
                let zones = match read_applied_platform_preset(&project, &composition_id) {
                    Ok(Some(applied)) => applied.safe_zones,
                    Ok(None) => SafeZoneGuides::standard_90_80(),
                    Err(err) => {
                        return Err(AcpError::HostRejected {
                            reason: err.to_string(),
                        });
                    }
                };
                Some(GuideOverlayConfig::safe_zones(
                    zones.action_safe.as_array(),
                    zones.title_safe.as_array(),
                ))
            } else {
                None
            };

            let (expected_width, expected_height) = eval_target.output_dimensions();
            // Pre-validate `.zonda/cache/qa` canonical boundary before doing GPU/FFmpeg work.
            let qa_dir = ensure_checked_qa_cache_dir(&canonical_dir)?;

            let project_dir_fonts = canonical_dir.clone();
            let (fonts, project) = tokio::task::spawn_blocking(move || {
                (ProjectFonts::load(&project_dir_fonts, &project), project)
            })
            .await
            .map_err(|err| AcpError::HostRejected {
                reason: format!("Project font loading worker failed: {err}"),
            })?;

            // Snapshots are immutable in `.zonda/history.db`, so key snapshot QA PNGs
            // deterministically (including `payload_sha256` so recreated history DBs never
            // collide on reused sequential snapshot IDs, and the usable Project fonts, whose files
            // can change after the snapshot was taken) and reuse an existing validated PNG on
            // disk to prevent duplicate cache accumulation across repeated Compare requests.
            let deterministic_file_name =
                validated_snapshot_key
                    .as_ref()
                    .map(|(snap_id, payload_sha256)| {
                        build_snapshot_qa_png_filename(
                            snap_id,
                            payload_sha256,
                            &request.deliverable_id,
                            request.target,
                            request.show_safe_zones,
                            &fonts,
                        )
                    });
            if let Some(ref cached_file_name) = deterministic_file_name {
                let candidate = qa_dir.join(cached_file_name);
                // Reject symlinks (including intra-cache symlinks) before trusting a cached file;
                // treat them as a cache miss so the subsequent atomic temp+rename replaces the
                // symlink itself without touching its target. `load_validated_cached_png` also
                // opens `candidate` with `O_NOFOLLOW` on Unix to close any TOCTOU window.
                if let Ok(Some(canonical_cached)) =
                    verify_existing_child_within_root(&qa_dir, cached_file_name)
                    && canonical_cached == candidate
                {
                    let candidate_bg = candidate.clone();
                    let cached_hit = tokio::task::spawn_blocking(move || {
                        load_validated_cached_png(
                            &candidate_bg,
                            expected_width,
                            expected_height,
                        )
                    })
                    .await
                    .map_err(|err| AcpError::HostRejected {
                        reason: format!("cached snapshot PNG validation worker failed: {err}"),
                    })?;
                    if let Some((png_bytes_len, sha256, png_base64)) = cached_hit {
                        let project_diag = project.clone();
                        let fonts_diag = fonts.clone();
                        let composition_id_diag = composition_id.clone();
                        let report = tokio::task::spawn_blocking(move || {
                            compute_target_layout_diagnostics(
                                &project_diag,
                                &composition_id_diag,
                                &eval_target,
                                &fonts_diag,
                            )
                        })
                        .await
                        .map_err(|err| AcpError::HostRejected {
                            reason: format!(
                                "cached snapshot layout diagnostics worker failed: {err}"
                            ),
                        })??;
                        return Ok(RenderFrameResult {
                            project_dir: canonical_dir.to_string_lossy().into_owned(),
                            deliverable_id: request.deliverable_id,
                            composition_id,
                            target: request.target,
                            show_safe_zones: request.show_safe_zones,
                            width: expected_width,
                            height: expected_height,
                            relative_path: format!(
                                "{INTERNALS_DIR_NAME}/{CACHE_DIR_NAME}/{QA_CACHE_DIR_NAME}/{cached_file_name}"
                            ),
                            output_path: canonical_cached.to_string_lossy().into_owned(),
                            mime_type: "image/png".to_string(),
                            png_bytes: png_bytes_len,
                            sha256,
                            png_base64,
                            diagnostics: report.diagnostics,
                        });
                    }
                }
            }

            let mut gpu_guard = self.state.offscreen_gpu.clone().lock_owned().await;
            let deliverable_id = request.deliverable_id.clone();
            let target = request.target;
            let show_safe_zones = request.show_safe_zones;

            tokio::task::spawn_blocking(move || {
                let report = compute_target_layout_diagnostics(
                    &project,
                    &composition_id,
                    &eval_target,
                    &fonts,
                )?;

                if gpu_guard.is_none() {
                    let gpu = OffscreenGpu::new().map_err(|err| AcpError::HostRejected {
                        reason: err.to_string(),
                    })?;
                    *gpu_guard = Some(gpu);
                }
                let Some(gpu) = gpu_guard.as_ref() else {
                    return Err(AcpError::HostRejected {
                        reason: "offscreen GPU context unavailable".to_string(),
                    });
                };

                let mut renderer = SceneRenderer::new();
                renderer.set_project_fonts(&fonts);
                let rendered = match &eval_target {
                    EvaluatedRenderTarget::StaticScene(scene) => gpu
                        .render_scene_rgba_with_guides(
                            &mut renderer,
                            &canonical_dir,
                            scene,
                            guides.as_ref(),
                        )
                        .map_err(|err| AcpError::HostRejected {
                            reason: err.to_string(),
                        })?,
                    EvaluatedRenderTarget::TimedFrame(frame) => {
                        renderer.ensure_device(gpu.device_key(), gpu.device());
                        for vlayer in frame.video_layers() {
                            let Some(media) = project.media.get(&vlayer.media_id) else {
                                return Err(AcpError::HostNotFound {
                                    reason: format!("Smart Media `{}` not found", vlayer.media_id),
                                });
                            };
                            let source_path = resolve_smart_media_path(&canonical_dir, media)
                                .map_err(|err| AcpError::HostRejected {
                                    reason: err.to_string(),
                                })?;
                            let decoded = decode_frame_at(&source_path, vlayer.source_time)
                                .map_err(|err| AcpError::HostRejected {
                                    reason: err.to_string(),
                                })?;
                            let color_space = match decoded.color_space {
                                ColorSpace::Bt709 => YuvColorSpace::Bt709,
                                ColorSpace::Bt601 => YuvColorSpace::Bt601,
                            };
                            let color_range = match decoded.color_range {
                                ColorRange::Limited => YuvColorRange::Limited,
                                ColorRange::Full => YuvColorRange::Full,
                            };
                            let yuv_key = yuv_layer_cache_key(&vlayer.track_id, &vlayer.clip_id);
                            renderer
                                .upload_yuv420p(
                                    gpu.device(),
                                    gpu.queue(),
                                    &yuv_key,
                                    Yuv420pPlaneData {
                                        width: decoded.width,
                                        height: decoded.height,
                                        y_plane: &decoded.y_plane,
                                        u_plane: &decoded.u_plane,
                                        v_plane: &decoded.v_plane,
                                        y_stride: decoded.y_stride,
                                        uv_stride: decoded.uv_stride,
                                        color_space,
                                        color_range,
                                    },
                                )
                                .map_err(|err| AcpError::HostRejected {
                                    reason: err.to_string(),
                                })?;
                        }
                        gpu.render_frame_rgba_with_guides(
                            &mut renderer,
                            &canonical_dir,
                            frame,
                            guides.as_ref(),
                        )
                        .map_err(|err| AcpError::HostRejected {
                            reason: err.to_string(),
                        })?
                    }
                };

                let png_bytes =
                    encode_png_bytes(&rendered).map_err(|err| AcpError::HostRejected {
                        reason: err.to_string(),
                    })?;
                let qa_dir = ensure_checked_qa_cache_dir(&canonical_dir)?;
                let file_name = deterministic_file_name.unwrap_or_else(|| {
                    build_qa_png_filename(&deliverable_id, target, show_safe_zones)
                });
                let written_path =
                    write_atomic(&qa_dir, &file_name, &png_bytes).map_err(|err| {
                        AcpError::HostRejected {
                            reason: err.to_string(),
                        }
                    })?;
                let canonical_written =
                    fs::canonicalize(&written_path).map_err(|source| AcpError::Io {
                        path: written_path.clone(),
                        source,
                    })?;
                if !canonical_written.starts_with(&qa_dir) {
                    return Err(AcpError::PathTraversal {
                        path: canonical_written,
                    });
                }

                let sha256 = sha256_bytes(&png_bytes);
                let png_base64 = if png_bytes.len() <= MAX_INLINE_MCP_PNG_BYTES {
                    Some(encode_base64_standard(&png_bytes))
                } else {
                    None
                };

                Ok(RenderFrameResult {
                    project_dir: canonical_dir.to_string_lossy().into_owned(),
                    deliverable_id,
                    composition_id,
                    target,
                    show_safe_zones,
                    width: rendered.width,
                    height: rendered.height,
                    relative_path: format!(
                        "{INTERNALS_DIR_NAME}/{CACHE_DIR_NAME}/{QA_CACHE_DIR_NAME}/{file_name}"
                    ),
                    output_path: canonical_written.to_string_lossy().into_owned(),
                    mime_type: "image/png".to_string(),
                    png_bytes: png_bytes.len(),
                    sha256,
                    png_base64,
                    diagnostics: report.diagnostics,
                })
            })
            .await
            .map_err(|err| AcpError::HostRejected {
                reason: format!("render_frame worker task failed: {err}"),
            })?
        })
    }
}

enum EvaluatedRenderTarget {
    StaticScene(EvaluatedScene),
    TimedFrame(EvaluatedFrame),
}

impl EvaluatedRenderTarget {
    fn output_dimensions(&self) -> (u32, u32) {
        match self {
            Self::StaticScene(scene) => (scene.output_width, scene.output_height),
            Self::TimedFrame(frame) => (frame.output_width, frame.output_height),
        }
    }
}

const PNG_SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
const PNG_IHDR_TAG: &[u8; 4] = b"IHDR";
const PNG_MIN_HEADER_BYTES: usize = 24;
const MAX_CACHED_SNAPSHOT_PNG_BYTES: usize = 16 * 1024 * 1024;
const MAX_CACHED_SNAPSHOT_DIMENSION: u32 = 8_192;
const MAX_CACHED_SNAPSHOT_PIXELS: u64 = 33_554_432;

/// Parses PNG signature and IHDR width/height from the first 24 bytes BEFORE full RGBA
/// decompression so oversized/mismatched PNGs (e.g., an 8192×8192 bomb) never allocate pixel RAM.
fn parse_png_ihdr_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < PNG_MIN_HEADER_BYTES || !bytes.starts_with(PNG_SIGNATURE) {
        return None;
    }
    let ihdr_len = u32::from_be_bytes(bytes.get(8..12)?.try_into().ok()?);
    if ihdr_len != 13 || bytes.get(12..16) != Some(PNG_IHDR_TAG.as_slice()) {
        return None;
    }
    let width = u32::from_be_bytes(bytes.get(16..20)?.try_into().ok()?);
    let height = u32::from_be_bytes(bytes.get(20..24)?.try_into().ok()?);
    if width == 0 || height == 0 {
        return None;
    }
    Some((width, height))
}

/// Opens a regular file without following symlinks (`O_NOFOLLOW` on Unix), verifies `fstat`
/// `is_file()` on the open descriptor, and reads at most `max_bytes` directly from that FD.
fn read_bounded_regular_file_nofollow(path: &Path, max_bytes: usize) -> Option<Vec<u8>> {
    use std::io::Read;

    let mut opts = fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    #[cfg(not(unix))]
    {
        let meta = fs::symlink_metadata(path).ok()?;
        if meta.file_type().is_symlink() || !meta.file_type().is_file() {
            return None;
        }
    }
    let file = opts.open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.file_type().is_file() || meta.len() > max_bytes as u64 {
        return None;
    }
    let mut buf = Vec::with_capacity((meta.len() as usize).min(max_bytes).min(1024 * 1024));
    let mut limited = file.take((max_bytes as u64).saturating_add(1));
    limited.read_to_end(&mut buf).ok()?;
    if buf.len() > max_bytes {
        return None;
    }
    Some(buf)
}

fn load_validated_cached_png(
    path: &Path,
    expected_width: u32,
    expected_height: u32,
) -> Option<(usize, String, Option<String>)> {
    let png_bytes = read_bounded_regular_file_nofollow(path, MAX_CACHED_SNAPSHOT_PNG_BYTES)?;
    let (ihdr_width, ihdr_height) = parse_png_ihdr_dimensions(&png_bytes)?;
    let ihdr_pixels = u64::from(ihdr_width).saturating_mul(u64::from(ihdr_height));
    if ihdr_width > MAX_CACHED_SNAPSHOT_DIMENSION
        || ihdr_height > MAX_CACHED_SNAPSHOT_DIMENSION
        || ihdr_pixels > MAX_CACHED_SNAPSHOT_PIXELS
        || ihdr_width != expected_width
        || ihdr_height != expected_height
    {
        return None;
    }
    let decoded = decode_png_bytes(&png_bytes).ok()?;
    if decoded.width != expected_width || decoded.height != expected_height {
        return None;
    }
    let sha256 = sha256_bytes(&png_bytes);
    let png_base64 = if png_bytes.len() <= MAX_INLINE_MCP_PNG_BYTES {
        Some(encode_base64_standard(&png_bytes))
    } else {
        None
    };
    Some((png_bytes.len(), sha256, png_base64))
}

fn evaluate_deliverable_render_target(
    project: &zonda_doc::Project,
    deliverable_id: &str,
    target: RenderFrameTarget,
) -> Result<(String, EvaluatedRenderTarget), AcpError> {
    let Some(deliverable) = project.deliverables.get(deliverable_id) else {
        return Err(AcpError::HostNotFound {
            reason: format!("deliverable `{deliverable_id}` not found"),
        });
    };
    let Some(composition) = project.compositions.get(&deliverable.composition_id) else {
        return Err(AcpError::HostNotFound {
            reason: format!("composition `{}` not found", deliverable.composition_id),
        });
    };
    let composition_id = composition.id.clone();

    let eval_target = match (&composition.body, target) {
        (CompositionKind::Static { pages }, RenderFrameTarget::Page { page_index }) => {
            if page_index >= pages.len() {
                return Err(AcpError::HostRejected {
                    reason: format!(
                        "page_index {page_index} out of range for static composition `{composition_id}` ({} page(s))",
                        pages.len()
                    ),
                });
            }
            let scenes =
                eval_deliverable_pages(project, deliverable_id).map_err(|err| {
                    AcpError::HostRejected {
                        reason: err.to_string(),
                    }
                })?;
            let Some(scene) = scenes.into_iter().nth(page_index) else {
                return Err(AcpError::HostRejected {
                    reason: format!(
                        "page_index {page_index} missing from evaluated static composition `{composition_id}`"
                    ),
                });
            };
            EvaluatedRenderTarget::StaticScene(scene)
        }
        (CompositionKind::Static { pages: _ }, RenderFrameTarget::Tick { ticks: _ }) => {
            return Err(AcpError::HostRejected {
                reason: format!(
                    "deliverable `{deliverable_id}` binds static composition `{composition_id}`; specify `page_index` instead of `ticks`"
                ),
            });
        }
        (CompositionKind::Timed { timeline }, RenderFrameTarget::Tick { ticks }) => {
            if ticks < 0 || ticks >= timeline.duration.as_i64() {
                return Err(AcpError::HostRejected {
                    reason: format!(
                        "tick {ticks} out of range for timed composition `{composition_id}` duration [0, {})",
                        timeline.duration.as_i64()
                    ),
                });
            }
            let frame = eval_deliverable_at(project, deliverable_id, Ticks::new(ticks)).map_err(
                |err| AcpError::HostRejected {
                    reason: err.to_string(),
                },
            )?;
            EvaluatedRenderTarget::TimedFrame(frame)
        }
        (CompositionKind::Timed { timeline: _ }, RenderFrameTarget::Page { page_index: _ }) => {
            return Err(AcpError::HostRejected {
                reason: format!(
                    "deliverable `{deliverable_id}` binds timed composition `{composition_id}`; specify exact `zonda-time` `ticks` instead of `page_index`"
                ),
            });
        }
    };

    Ok((composition_id, eval_target))
}

fn compute_target_layout_diagnostics(
    project: &zonda_doc::Project,
    composition_id: &str,
    eval_target: &EvaluatedRenderTarget,
    fonts: &ProjectFonts,
) -> Result<LayoutDiagnosticReport, AcpError> {
    let safe_zones = match read_applied_platform_preset(project, composition_id) {
        Ok(Some(applied)) => Some(SafeZoneBounds {
            action_safe: NormalizedZoneRect {
                x: applied.safe_zones.action_safe.x,
                y: applied.safe_zones.action_safe.y,
                width: applied.safe_zones.action_safe.width,
                height: applied.safe_zones.action_safe.height,
            },
            title_safe: NormalizedZoneRect {
                x: applied.safe_zones.title_safe.x,
                y: applied.safe_zones.title_safe.y,
                width: applied.safe_zones.title_safe.width,
                height: applied.safe_zones.title_safe.height,
            },
        }),
        Ok(None) => None,
        Err(err) => {
            return Err(AcpError::HostRejected {
                reason: err.to_string(),
            });
        }
    };

    let config = LayoutDiagnosticsConfig {
        safe_zones,
        ..LayoutDiagnosticsConfig::default()
    };

    let mut text_measure_err: Option<String> = None;
    let mut caption_measure_err: Option<String> = None;
    let result = {
        let measure_text_layer = |text: &str, language: &str, style: &zonda_doc::TextStyle| {
            measure_text(text, language, style, fonts).map_err(|err| {
                text_measure_err = Some(format!("Parley text layout measurement failed: {err}"));
                ProtoError::InvalidField {
                    field: "text.measured_size",
                    reason: "Parley text layout measurement failed",
                }
            })
        };
        let measure_caption_layer = |caption: &zonda_doc::EvaluatedCaptionLayer| {
            measure_caption(caption, fonts).map_err(|err| {
                caption_measure_err =
                    Some(format!("Parley caption layout measurement failed: {err}"));
                ProtoError::InvalidField {
                    field: "caption.measured_size",
                    reason: "Parley caption layout measurement failed",
                }
            })
        };

        match eval_target {
            EvaluatedRenderTarget::StaticScene(scene) => {
                evaluate_scene_layout_diagnostics_with_captions(
                    scene,
                    &config,
                    measure_text_layer,
                    measure_caption_layer,
                )
            }
            EvaluatedRenderTarget::TimedFrame(frame) => {
                evaluate_frame_layout_diagnostics_with_captions(
                    frame,
                    &config,
                    measure_text_layer,
                    measure_caption_layer,
                )
            }
        }
    };

    result.map_err(|err| AcpError::HostRejected {
        reason: text_measure_err
            .or(caption_measure_err)
            .unwrap_or_else(|| err.to_string()),
    })
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpRpcRequest {
    jsonrpc: String,
    #[serde(default)]
    id: Option<Value>,
    method: String,
    #[serde(default)]
    params: Value,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct McpToolCallParams {
    name: String,
    #[serde(default)]
    arguments: Value,
    #[serde(default, rename = "_meta")]
    _meta: Option<Value>,
}

/// Axum handler for `POST /v1/mcp` implementing Streamable HTTP JSON-RPC 2.0 MCP backed by
/// [`DaemonAgentHost`] (`&dyn AgentHost`) under ADR-0002 security controls.
pub(crate) async fn handle_mcp(
    State(state): State<AppState>,
    Extension(auth): Extension<RequestAuth>,
    body: Body,
) -> Result<Response, ApiError> {
    let req: McpRpcRequest = read_bounded_body_json(body).await?;
    if req.jsonrpc != "2.0" {
        return Ok(mcp_jsonrpc_error(
            req.id,
            -32600,
            "invalid jsonrpc version; expected \"2.0\"".to_string(),
        ));
    }

    // Notifications carry no `id` and expect no JSON-RPC response body.
    if req.id.is_none() {
        if req.method == "notifications/initialized" || req.method.starts_with("notifications/") {
            return Ok(StatusCode::ACCEPTED.into_response());
        }
        return Ok(mcp_jsonrpc_error(
            None,
            -32600,
            format!("method `{}` requires a JSON-RPC id", req.method),
        ));
    }

    let id = req.id.unwrap_or(Value::Null);
    match req.method.as_str() {
        "initialize" => Ok(mcp_jsonrpc_ok(
            id,
            json!({
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": {
                    "tools": {
                        "listChanged": false
                    }
                },
                "serverInfo": {
                    "name": "zonda-mcp",
                    "version": env!("CARGO_PKG_VERSION")
                }
            }),
        )),
        "ping" => Ok(mcp_jsonrpc_ok(id, json!({}))),
        "tools/list" => {
            let tools = zonda_mcp_tool_descriptors();
            Ok(mcp_jsonrpc_ok(id, json!({ "tools": tools })))
        }
        "tools/call" => {
            let call: McpToolCallParams = match serde_json::from_value(req.params) {
                Ok(parsed) => parsed,
                Err(err) => {
                    return Ok(mcp_jsonrpc_error(
                        Some(id),
                        -32602,
                        format!("invalid tools/call params: {err}"),
                    ));
                }
            };
            let host = DaemonAgentHost::new(state.clone());
            let result =
                dispatch_mcp_tool_call(&state, &host, &auth, &call.name, call.arguments).await;
            match result {
                Ok(McpToolPayload::Structured(tool_payload)) => {
                    Ok(mcp_jsonrpc_ok(id, mcp_tool_ok(tool_payload)))
                }
                Ok(McpToolPayload::RenderFrame(rendered)) => {
                    Ok(mcp_jsonrpc_ok(id, mcp_tool_render_frame_ok(*rendered)))
                }
                Err(McpCallFailure::UnknownTool(name)) => Ok(mcp_jsonrpc_error(
                    Some(id),
                    -32602,
                    format!("unknown MCP tool `{name}`"),
                )),
                Err(McpCallFailure::ToolError(msg)) => Ok(mcp_jsonrpc_ok(id, mcp_tool_err(msg))),
            }
        }
        other => Ok(mcp_jsonrpc_error(
            Some(id),
            -32601,
            format!("unknown MCP method `{other}`"),
        )),
    }
}

enum McpToolPayload {
    Structured(Value),
    RenderFrame(Box<RenderFrameResult>),
}

enum McpCallFailure {
    UnknownTool(String),
    ToolError(String),
}

fn reject_unknown_arg_keys(
    args_obj: &serde_json::Map<String, Value>,
    allowed: &[&str],
) -> Result<(), McpCallFailure> {
    for key in args_obj.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(McpCallFailure::ToolError(format!(
                "unexpected argument `{key}`"
            )));
        }
    }
    Ok(())
}

fn optional_str_arg<'a>(
    args_obj: &'a serde_json::Map<String, Value>,
    key: &str,
) -> Result<Option<&'a str>, McpCallFailure> {
    match args_obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(McpCallFailure::ToolError(format!(
            "argument `{key}` must be a string"
        ))),
    }
}

fn required_str_arg<'a>(
    args_obj: &'a serde_json::Map<String, Value>,
    key: &str,
) -> Result<&'a str, McpCallFailure> {
    match args_obj.get(key) {
        Some(Value::String(s)) => Ok(s.as_str()),
        Some(_) => Err(McpCallFailure::ToolError(format!(
            "argument `{key}` must be a string"
        ))),
        None => Err(McpCallFailure::ToolError(format!(
            "missing required string argument `{key}`"
        ))),
    }
}

fn optional_bool_arg(
    args_obj: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<Option<bool>, McpCallFailure> {
    match args_obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(McpCallFailure::ToolError(format!(
            "argument `{key}` must be a boolean"
        ))),
    }
}

fn parse_non_negative_usize(val: &Value, field: &str) -> Result<usize, McpCallFailure> {
    let Some(raw) = val.as_u64() else {
        return Err(McpCallFailure::ToolError(format!(
            "argument `{field}` must be a non-negative integer"
        )));
    };
    usize::try_from(raw).map_err(|_| {
        McpCallFailure::ToolError(format!("argument `{field}` exceeds supported index range"))
    })
}

fn parse_exact_ticks(val: &Value, field: &str) -> Result<i64, McpCallFailure> {
    let Some(raw) = val.as_i64() else {
        return Err(McpCallFailure::ToolError(format!(
            "argument `{field}` must be an exact integer zonda-time tick (floats are rejected)"
        )));
    };
    if raw < 0 {
        return Err(McpCallFailure::ToolError(format!(
            "argument `{field}` cannot be negative"
        )));
    }
    Ok(raw)
}

fn parse_render_frame_target(
    tool_name: &str,
    args_obj: &serde_json::Map<String, Value>,
) -> Result<RenderFrameTarget, McpCallFailure> {
    let target_val = args_obj.get("target").filter(|v| !v.is_null());
    let flat_page = args_obj.get("page_index").filter(|v| !v.is_null());
    let flat_ticks = args_obj.get("ticks").filter(|v| !v.is_null());

    if target_val.is_some() && (flat_page.is_some() || flat_ticks.is_some()) {
        return Err(McpCallFailure::ToolError(
            "specify either `target` or top-level `page_index`/`ticks`, not both".to_string(),
        ));
    }
    if flat_page.is_some() && flat_ticks.is_some() {
        return Err(McpCallFailure::ToolError(
            "specify either `page_index` or `ticks`, not both".to_string(),
        ));
    }

    if let Some(target) = target_val {
        let Some(obj) = target.as_object() else {
            return Err(McpCallFailure::ToolError(
                "argument `target` must be a JSON object".to_string(),
            ));
        };
        let kind = match obj.get("kind") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.as_str()),
            Some(_) => {
                return Err(McpCallFailure::ToolError(
                    "argument `target.kind` must be a string (`page` or `tick`)".to_string(),
                ));
            }
        };
        let has_page = obj.get("page_index").is_some_and(|v| !v.is_null());
        let has_ticks = obj.get("ticks").is_some_and(|v| !v.is_null());
        if has_page && has_ticks {
            return Err(McpCallFailure::ToolError(
                "argument `target` cannot contain both `page_index` and `ticks`".to_string(),
            ));
        }
        match kind {
            Some("page") => {
                reject_unknown_arg_keys(obj, &["kind", "page_index"])?;
                let Some(v) = obj.get("page_index").filter(|v| !v.is_null()) else {
                    return Err(McpCallFailure::ToolError(
                        "page target requires integer `target.page_index`".to_string(),
                    ));
                };
                Ok(RenderFrameTarget::Page {
                    page_index: parse_non_negative_usize(v, "target.page_index")?,
                })
            }
            Some("tick") => {
                reject_unknown_arg_keys(obj, &["kind", "ticks"])?;
                let Some(v) = obj.get("ticks").filter(|v| !v.is_null()) else {
                    return Err(McpCallFailure::ToolError(
                        "tick target requires exact integer `target.ticks`".to_string(),
                    ));
                };
                Ok(RenderFrameTarget::Tick {
                    ticks: parse_exact_ticks(v, "target.ticks")?,
                })
            }
            Some(other) => Err(McpCallFailure::ToolError(format!(
                "unsupported `target.kind` `{other}` (expected `page` or `tick`)"
            ))),
            None => {
                if let Some(v) = obj.get("page_index").filter(|v| !v.is_null()) {
                    reject_unknown_arg_keys(obj, &["kind", "page_index"])?;
                    Ok(RenderFrameTarget::Page {
                        page_index: parse_non_negative_usize(v, "target.page_index")?,
                    })
                } else if let Some(v) = obj.get("ticks").filter(|v| !v.is_null()) {
                    reject_unknown_arg_keys(obj, &["kind", "ticks"])?;
                    Ok(RenderFrameTarget::Tick {
                        ticks: parse_exact_ticks(v, "target.ticks")?,
                    })
                } else {
                    Err(McpCallFailure::ToolError(
                        "argument `target` must specify `page_index` or `ticks`".to_string(),
                    ))
                }
            }
        }
    } else if let Some(v) = flat_page {
        Ok(RenderFrameTarget::Page {
            page_index: parse_non_negative_usize(v, "page_index")?,
        })
    } else if let Some(v) = flat_ticks {
        Ok(RenderFrameTarget::Tick {
            ticks: parse_exact_ticks(v, "ticks")?,
        })
    } else {
        Err(McpCallFailure::ToolError(format!(
            "{tool_name} requires `target`, `page_index`, or `ticks`"
        )))
    }
}

fn optional_string_list_arg(
    args_obj: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<Option<Vec<String>>, McpCallFailure> {
    match args_obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(items)) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let Some(s) = item.as_str() else {
                    return Err(McpCallFailure::ToolError(format!(
                        "argument `{key}` must be an array of strings"
                    )));
                };
                out.push(s.to_string());
            }
            Ok(Some(out))
        }
        Some(_) => Err(McpCallFailure::ToolError(format!(
            "argument `{key}` must be an array of strings"
        ))),
    }
}

fn parse_shader_target_arg(
    args_obj: &serde_json::Map<String, Value>,
) -> Result<ShaderFilterTarget, McpCallFailure> {
    let Some(value) = args_obj.get("target").filter(|v| !v.is_null()) else {
        return Err(McpCallFailure::ToolError(
            "missing required object argument `target`".to_string(),
        ));
    };
    serde_json::from_value(value.clone())
        .map_err(|err| McpCallFailure::ToolError(format!("invalid shader filter `target`: {err}")))
}

fn parse_shader_params_arg(
    args_obj: &serde_json::Map<String, Value>,
) -> Result<BTreeMap<String, ShaderParamValue>, McpCallFailure> {
    match args_obj.get("params") {
        None | Some(Value::Null) => Ok(BTreeMap::new()),
        Some(Value::Object(map)) => serde_json::from_value(Value::Object(map.clone()))
            .map_err(|err| McpCallFailure::ToolError(format!("invalid shader `params`: {err}"))),
        Some(_) => Err(McpCallFailure::ToolError(
            "argument `params` must be a JSON object".to_string(),
        )),
    }
}

fn parse_transcribe_args(
    args_obj: &serde_json::Map<String, Value>,
) -> Result<TranscribeMediaHostRequest, McpCallFailure> {
    let composition_id = required_str_arg(args_obj, "composition_id")?.to_string();
    let language = required_str_arg(args_obj, "language")?.to_string();
    Ok(TranscribeMediaHostRequest {
        composition_id,
        media_id: optional_str_arg(args_obj, "media_id")?.map(ToOwned::to_owned),
        source_path: optional_str_arg(args_obj, "source_path")?.map(ToOwned::to_owned),
        language,
        tool_id: optional_str_arg(args_obj, "tool_id")?.map(ToOwned::to_owned),
        model_path: optional_str_arg(args_obj, "model_path")?.map(ToOwned::to_owned),
    })
}

fn parse_image_gen_args(
    args_obj: &serde_json::Map<String, Value>,
) -> Result<ImageGenRequest, McpCallFailure> {
    // `ImageGenRequest` carries `#[serde(deny_unknown_fields)]`, so serde rejects unknown keys.
    let request: ImageGenRequest = serde_json::from_value(Value::Object(args_obj.clone()))
        .map_err(|err| {
            McpCallFailure::ToolError(format!("invalid generate_image arguments: {err}"))
        })?;
    request
        .validate()
        .map_err(|err| McpCallFailure::ToolError(err.to_string()))?;
    Ok(request)
}

fn parse_create_brand_kit_args(
    args_obj: &serde_json::Map<String, Value>,
) -> Result<CreateBrandKitHostRequest, McpCallFailure> {
    let id = required_str_arg(args_obj, "id")?;
    let name = required_str_arg(args_obj, "name")?;
    let version = required_str_arg(args_obj, "version")?;
    let palette_map = match args_obj.get("palette") {
        Some(Value::Object(map)) => map,
        Some(_) => {
            return Err(McpCallFailure::ToolError(
                "argument `palette` must be a JSON object".to_string(),
            ));
        }
        None => {
            return Err(McpCallFailure::ToolError(
                "missing required object argument `palette`".to_string(),
            ));
        }
    };
    if palette_map.is_empty() || palette_map.len() > MAX_BRAND_KIT_COLORS {
        return Err(McpCallFailure::ToolError(
            "argument `palette` must define between 1 and 64 color tokens".to_string(),
        ));
    }
    if let Some(val) = args_obj.get("typography").filter(|v| !v.is_null()) {
        let Some(map) = val.as_object() else {
            return Err(McpCallFailure::ToolError(
                "argument `typography` must be a JSON object".to_string(),
            ));
        };
        if map.len() > MAX_BRAND_KIT_FONTS {
            return Err(McpCallFailure::ToolError(
                "argument `typography` exceeds maximum allowed font tokens (32)".to_string(),
            ));
        }
    }
    if let Some(val) = args_obj.get("font_sizes").filter(|v| !v.is_null()) {
        let Some(map) = val.as_object() else {
            return Err(McpCallFailure::ToolError(
                "argument `font_sizes` must be a JSON object".to_string(),
            ));
        };
        if map.len() > MAX_BRAND_KIT_FONT_SIZES {
            return Err(McpCallFailure::ToolError(
                "argument `font_sizes` exceeds maximum allowed entries (32)".to_string(),
            ));
        }
    }
    let description = optional_str_arg(args_obj, "description")?;
    let logo_path = optional_str_arg(args_obj, "logo_path")?;
    let voice_notes = optional_str_arg(args_obj, "voice_notes")?;
    if let Some(logo) = logo_path
        && logo.len() > MAX_BRAND_LOGO_PATH_BYTES
    {
        return Err(McpCallFailure::ToolError(
            "argument `logo_path` exceeds maximum byte length".to_string(),
        ));
    }
    if let Some(notes) = voice_notes
        && notes.len() > MAX_BRAND_VOICE_NOTES_BYTES
    {
        return Err(McpCallFailure::ToolError(
            "argument `voice_notes` exceeds maximum allowed length (16 KiB)".to_string(),
        ));
    }
    let approx_text_bytes = id
        .len()
        .saturating_add(name.len())
        .saturating_add(version.len())
        .saturating_add(description.map_or(0, str::len))
        .saturating_add(logo_path.map_or(0, str::len))
        .saturating_add(voice_notes.map_or(0, str::len));
    if approx_text_bytes > DEFAULT_MAX_PLUGIN_MANIFEST_BYTES {
        return Err(McpCallFailure::ToolError(format!(
            "brand kit manifest exceeds maximum allowed size ({approx_text_bytes} bytes > {DEFAULT_MAX_PLUGIN_MANIFEST_BYTES} bytes)"
        )));
    }

    let mut payload = serde_json::Map::with_capacity(args_obj.len());
    for (k, v) in args_obj {
        if k == "project_dir" {
            continue;
        }
        if v.is_null()
            && matches!(
                k.as_str(),
                "description"
                    | "typography"
                    | "font_sizes"
                    | "logo_path"
                    | "voice_notes"
                    | "overwrite"
            )
        {
            continue;
        }
        payload.insert(k.clone(), v.clone());
    }

    serde_json::from_value(Value::Object(payload))
        .map_err(|err| McpCallFailure::ToolError(format!("invalid create_brand_kit args: {err}")))
}

async fn active_turn_context_for(
    state: &AppState,
    auth: &RequestAuth,
) -> Option<TurnSnapshotContext> {
    match auth {
        RequestAuth::McpSession {
            project_dir: scoped_dir,
            thread_id,
        } => state.chats.active_turn_context(scoped_dir, thread_id).await,
        RequestAuth::Daemon => None,
    }
}

fn resolve_optional_authorized_project_dir(
    auth: &RequestAuth,
    raw_project_dir: Option<&str>,
) -> Result<Option<PathBuf>, McpCallFailure> {
    match raw_project_dir {
        Some(raw) => resolve_authorized_project_dir(auth, Some(raw)).map(Some),
        None => match auth {
            RequestAuth::McpSession {
                project_dir: scoped_dir,
                thread_id: _,
            } => Ok(Some(scoped_dir.clone())),
            RequestAuth::Daemon => Ok(None),
        },
    }
}

/// Restricts session-scoped MCP media source paths to the token's bound Project directory.
/// Daemon-authenticated calls (trusted local user) may import/relink arbitrary absolute files.
fn ensure_session_scoped_media_path(
    auth: &RequestAuth,
    raw_path: &str,
    field: &str,
) -> Result<(), McpCallFailure> {
    let RequestAuth::McpSession {
        project_dir: scoped_dir,
        thread_id: _,
    } = auth
    else {
        return Ok(());
    };
    let candidate = PathBuf::from(raw_path);
    validate_no_traversal(&candidate)
        .map_err(|err| McpCallFailure::ToolError(err.to_string()))?;
    if !candidate.is_absolute() {
        return Err(McpCallFailure::ToolError(format!(
            "session-scoped MCP token requires absolute `{field}` inside its bound Project directory"
        )));
    }
    let canonical = fs::canonicalize(&candidate).map_err(|err| {
        McpCallFailure::ToolError(format!("invalid `{field}` `{}`: {err}", candidate.display()))
    })?;
    if !canonical.starts_with(scoped_dir) {
        return Err(McpCallFailure::ToolError(format!(
            "MCP session token cannot access media outside its bound Project directory via `{field}`"
        )));
    }
    Ok(())
}

async fn dispatch_mcp_tool_call(
    state: &AppState,
    host: &dyn AgentHost,
    auth: &RequestAuth,
    tool_name: &str,
    arguments: Value,
) -> Result<McpToolPayload, McpCallFailure> {
    let args_obj = match arguments {
        Value::Null => serde_json::Map::new(),
        Value::Object(map) => map,
        _ => {
            return Err(McpCallFailure::ToolError(
                "MCP tool arguments must be a JSON object".to_string(),
            ));
        }
    };

    let raw_project_dir = optional_str_arg(&args_obj, "project_dir")?;

    match tool_name {
        MCP_TOOL_INSPECT_PROJECT => {
            reject_unknown_arg_keys(&args_obj, &["project_dir"])?;
            let project_dir = resolve_authorized_project_dir(auth, raw_project_dir)?;
            host.inspect_project(&project_dir)
                .await
                .map(McpToolPayload::Structured)
                .map_err(|e| McpCallFailure::ToolError(e.to_string()))
        }
        MCP_TOOL_INSPECT_DELIVERABLE => {
            reject_unknown_arg_keys(&args_obj, &["project_dir", "deliverable_id"])?;
            let project_dir = resolve_authorized_project_dir(auth, raw_project_dir)?;
            let deliverable_id = required_str_arg(&args_obj, "deliverable_id")?;
            host.inspect_deliverable(&project_dir, deliverable_id)
                .await
                .map(McpToolPayload::Structured)
                .map_err(|e| McpCallFailure::ToolError(e.to_string()))
        }
        MCP_TOOL_INSPECT_COPY_DOCS => {
            reject_unknown_arg_keys(&args_obj, &["project_dir", "path"])?;
            let project_dir = resolve_authorized_project_dir(auth, raw_project_dir)?;
            let path = optional_str_arg(&args_obj, "path")?;
            host.inspect_copy_docs(&project_dir, path)
                .await
                .map(McpToolPayload::Structured)
                .map_err(|e| McpCallFailure::ToolError(e.to_string()))
        }
        MCP_TOOL_INSPECT_TRANSCRIPT => {
            reject_unknown_arg_keys(&args_obj, &["project_dir", "media_id", "path"])?;
            let project_dir = resolve_authorized_project_dir(auth, raw_project_dir)?;
            let media_id = optional_str_arg(&args_obj, "media_id")?;
            let path = optional_str_arg(&args_obj, "path")?;
            host.inspect_transcript(&project_dir, media_id, path)
                .await
                .map(McpToolPayload::Structured)
                .map_err(|e| McpCallFailure::ToolError(e.to_string()))
        }
        MCP_TOOL_DISPATCH_TRANSACTION => {
            reject_unknown_arg_keys(&args_obj, &["project_dir", "transaction"])?;
            let project_dir = resolve_authorized_project_dir(auth, raw_project_dir)?;
            let Some(tx_val) = args_obj.get("transaction").cloned() else {
                return Err(McpCallFailure::ToolError(
                    "dispatch_transaction requires object `transaction`".to_string(),
                ));
            };
            let tx: Transaction = serde_json::from_value(tx_val)
                .map_err(|err| McpCallFailure::ToolError(format!("invalid transaction: {err}")))?;
            let turn_ctx = active_turn_context_for(state, auth).await;
            let diff = host
                .dispatch_transaction(&project_dir, tx, turn_ctx)
                .await
                .map_err(|e| McpCallFailure::ToolError(e.to_string()))?;
            let val = serde_json::to_value(diff)
                .map_err(|e| McpCallFailure::ToolError(format!("failed to serialize diff: {e}")))?;
            Ok(McpToolPayload::Structured(val))
        }
        MCP_TOOL_RUN_MEDIA_TOOL => {
            reject_unknown_arg_keys(&args_obj, &["project_dir", "tool_name", "args"])?;
            let project_dir = resolve_authorized_project_dir(auth, raw_project_dir)?;
            let media_tool_name = required_str_arg(&args_obj, "tool_name")?;
            let tool_args = match args_obj.get("args") {
                None | Some(Value::Null) => json!({}),
                Some(Value::Object(map)) => Value::Object(map.clone()),
                Some(_) => {
                    return Err(McpCallFailure::ToolError(
                        "argument `args` must be a JSON object".to_string(),
                    ));
                }
            };
            if media_tool_name == "transcribe_media" {
                let Value::Object(nested) = &tool_args else {
                    return Err(McpCallFailure::ToolError(
                        "transcribe_media args must be a JSON object".to_string(),
                    ));
                };
                reject_unknown_arg_keys(
                    nested,
                    &[
                        "composition_id",
                        "media_id",
                        "source_path",
                        "language",
                        "tool_id",
                        "model_path",
                    ],
                )?;
                let request = parse_transcribe_args(nested)?;
                if let Some(raw_path) = request.source_path.as_deref() {
                    ensure_session_scoped_media_path(auth, raw_path, "source_path")?;
                }
                let turn_ctx = active_turn_context_for(state, auth).await;
                return host
                    .transcribe_media(&project_dir, request, turn_ctx)
                    .await
                    .map(McpToolPayload::Structured)
                    .map_err(|e| McpCallFailure::ToolError(e.to_string()));
            }
            if media_tool_name == "image_gen" {
                let Value::Object(nested) = &tool_args else {
                    return Err(McpCallFailure::ToolError(
                        "image_gen args must be a JSON object".to_string(),
                    ));
                };
                let request = parse_image_gen_args(nested)?;
                let turn_ctx = active_turn_context_for(state, auth).await;
                let result = host
                    .generate_image(&project_dir, request, turn_ctx)
                    .await
                    .map_err(|e| McpCallFailure::ToolError(e.to_string()))?;
                return serde_json::to_value(result)
                    .map(McpToolPayload::Structured)
                    .map_err(|err| McpCallFailure::ToolError(err.to_string()));
            }
            host.run_media_tool(&project_dir, media_tool_name, tool_args)
                .await
                .map(McpToolPayload::Structured)
                .map_err(|e| McpCallFailure::ToolError(e.to_string()))
        }
        MCP_TOOL_RELOAD_PLUGINS => {
            reject_unknown_arg_keys(&args_obj, &["project_dir"])?;
            let project_dir = match (auth, raw_project_dir) {
                (
                    RequestAuth::McpSession {
                        project_dir: _,
                        thread_id: _,
                    },
                    _,
                ) => Some(resolve_authorized_project_dir(auth, raw_project_dir)?),
                (RequestAuth::Daemon, Some(raw)) => {
                    Some(resolve_authorized_project_dir(auth, Some(raw))?)
                }
                (RequestAuth::Daemon, None) => None,
            };
            host.reload_plugins(project_dir.as_deref())
                .await
                .map(McpToolPayload::Structured)
                .map_err(|e| McpCallFailure::ToolError(e.to_string()))
        }
        MCP_TOOL_RENDER_FRAME => {
            reject_unknown_arg_keys(
                &args_obj,
                &[
                    "project_dir",
                    "deliverable_id",
                    "target",
                    "page_index",
                    "ticks",
                    "show_safe_zones",
                    "snapshot_id",
                ],
            )?;
            let project_dir = resolve_authorized_project_dir(auth, raw_project_dir)?;
            let deliverable_id = required_str_arg(&args_obj, "deliverable_id")?.to_string();
            let target = parse_render_frame_target(MCP_TOOL_RENDER_FRAME, &args_obj)?;
            let show_safe_zones = optional_bool_arg(&args_obj, "show_safe_zones")?.unwrap_or(false);
            let snapshot_id = optional_str_arg(&args_obj, "snapshot_id")?.map(ToOwned::to_owned);
            let req = RenderFrameRequest {
                deliverable_id,
                target,
                show_safe_zones,
                snapshot_id,
            };
            host.render_frame(&project_dir, req)
                .await
                .map(|rendered| McpToolPayload::RenderFrame(Box::new(rendered)))
                .map_err(|e| McpCallFailure::ToolError(e.to_string()))
        }
        MCP_TOOL_DESCRIBE_COMMANDS => {
            reject_unknown_arg_keys(&args_obj, &["project_dir", "filter"])?;
            let _ = resolve_optional_authorized_project_dir(auth, raw_project_dir)?;
            let filter = optional_str_arg(&args_obj, "filter")?.map(ToOwned::to_owned);
            host.describe_commands(DescribeCommandsRequest { filter })
                .await
                .map(McpToolPayload::Structured)
                .map_err(|e| McpCallFailure::ToolError(e.to_string()))
        }
        MCP_TOOL_LIST_PLUGINS => {
            reject_unknown_arg_keys(&args_obj, &["project_dir", "kind"])?;
            let project_dir = resolve_optional_authorized_project_dir(auth, raw_project_dir)?;
            let kind = optional_str_arg(&args_obj, "kind")?.map(ToOwned::to_owned);
            host.list_plugins(project_dir.as_deref(), ListPluginsRequest { kind })
                .await
                .map(McpToolPayload::Structured)
                .map_err(|e| McpCallFailure::ToolError(e.to_string()))
        }
        MCP_TOOL_APPLY_BRAND_KIT => {
            reject_unknown_arg_keys(&args_obj, &["project_dir", "brand_kit_id"])?;
            let project_dir = resolve_authorized_project_dir(auth, raw_project_dir)?;
            let brand_kit_id = required_str_arg(&args_obj, "brand_kit_id")?.to_string();
            let turn_ctx = active_turn_context_for(state, auth).await;
            host.apply_brand_kit(
                &project_dir,
                ApplyBrandKitHostRequest { brand_kit_id },
                turn_ctx,
            )
            .await
            .map(McpToolPayload::Structured)
            .map_err(|e| McpCallFailure::ToolError(e.to_string()))
        }
        MCP_TOOL_APPLY_PLATFORM_PRESET => {
            reject_unknown_arg_keys(&args_obj, &["project_dir", "composition_id", "preset_id"])?;
            let project_dir = resolve_authorized_project_dir(auth, raw_project_dir)?;
            let composition_id = required_str_arg(&args_obj, "composition_id")?.to_string();
            let preset_id = required_str_arg(&args_obj, "preset_id")?.to_string();
            let turn_ctx = active_turn_context_for(state, auth).await;
            host.apply_platform_preset(
                &project_dir,
                ApplyPlatformPresetHostRequest {
                    composition_id,
                    preset_id,
                },
                turn_ctx,
            )
            .await
            .map(McpToolPayload::Structured)
            .map_err(|e| McpCallFailure::ToolError(e.to_string()))
        }
        MCP_TOOL_APPLY_CAPTION_STYLE => {
            reject_unknown_arg_keys(
                &args_obj,
                &[
                    "project_dir",
                    "composition_id",
                    "track_id",
                    "preset_id",
                    "clip_ids",
                ],
            )?;
            let project_dir = resolve_authorized_project_dir(auth, raw_project_dir)?;
            let composition_id = required_str_arg(&args_obj, "composition_id")?.to_string();
            let track_id = required_str_arg(&args_obj, "track_id")?.to_string();
            let preset_id = required_str_arg(&args_obj, "preset_id")?.to_string();
            let clip_ids = optional_string_list_arg(&args_obj, "clip_ids")?;
            let turn_ctx = active_turn_context_for(state, auth).await;
            host.apply_caption_style(
                &project_dir,
                ApplyCaptionStyleHostRequest {
                    composition_id,
                    track_id,
                    preset_id,
                    clip_ids,
                },
                turn_ctx,
            )
            .await
            .map(McpToolPayload::Structured)
            .map_err(|e| McpCallFailure::ToolError(e.to_string()))
        }
        MCP_TOOL_APPLY_SHADER_FILTER => {
            reject_unknown_arg_keys(
                &args_obj,
                &["project_dir", "shader_id", "target", "binding_id", "params"],
            )?;
            let project_dir = resolve_authorized_project_dir(auth, raw_project_dir)?;
            let shader_id = required_str_arg(&args_obj, "shader_id")?.to_string();
            let target = parse_shader_target_arg(&args_obj)?;
            let binding_id = optional_str_arg(&args_obj, "binding_id")?.map(ToOwned::to_owned);
            let params = parse_shader_params_arg(&args_obj)?;
            let turn_ctx = active_turn_context_for(state, auth).await;
            host.apply_shader_filter(
                &project_dir,
                ApplyShaderFilterHostRequest {
                    shader_id,
                    target: serde_json::to_value(target).unwrap_or_else(|_| json!({})),
                    binding_id,
                    params: serde_json::to_value(params).unwrap_or_else(|_| json!({})),
                },
                turn_ctx,
            )
            .await
            .map(McpToolPayload::Structured)
            .map_err(|e| McpCallFailure::ToolError(e.to_string()))
        }
        MCP_TOOL_APPLY_CLIP_TRANSITION => {
            reject_unknown_arg_keys(
                &args_obj,
                &[
                    "project_dir",
                    "shader_id",
                    "composition_id",
                    "from_track_id",
                    "from_clip_id",
                    "to_track_id",
                    "to_clip_id",
                    "transition_id",
                    "params",
                ],
            )?;
            let project_dir = resolve_authorized_project_dir(auth, raw_project_dir)?;
            let shader_id = required_str_arg(&args_obj, "shader_id")?.to_string();
            let composition_id = required_str_arg(&args_obj, "composition_id")?.to_string();
            let from_track_id = required_str_arg(&args_obj, "from_track_id")?.to_string();
            let from_clip_id = required_str_arg(&args_obj, "from_clip_id")?.to_string();
            let to_track_id = required_str_arg(&args_obj, "to_track_id")?.to_string();
            let to_clip_id = required_str_arg(&args_obj, "to_clip_id")?.to_string();
            let transition_id =
                optional_str_arg(&args_obj, "transition_id")?.map(ToOwned::to_owned);
            let params = parse_shader_params_arg(&args_obj)?;
            let turn_ctx = active_turn_context_for(state, auth).await;
            host.apply_clip_transition(
                &project_dir,
                ApplyClipTransitionHostRequest {
                    shader_id,
                    composition_id,
                    from_track_id,
                    from_clip_id,
                    to_track_id,
                    to_clip_id,
                    transition_id,
                    params: serde_json::to_value(params).unwrap_or_else(|_| json!({})),
                },
                turn_ctx,
            )
            .await
            .map(McpToolPayload::Structured)
            .map_err(|e| McpCallFailure::ToolError(e.to_string()))
        }
        MCP_TOOL_INSTANTIATE_COPY_TEMPLATE => {
            reject_unknown_arg_keys(
                &args_obj,
                &[
                    "project_dir",
                    "deliverable_id",
                    "template_id",
                    "copy_doc_id",
                    "title",
                    "path",
                    "language",
                    "overwrite_existing",
                ],
            )?;
            let project_dir = resolve_authorized_project_dir(auth, raw_project_dir)?;
            let deliverable_id = required_str_arg(&args_obj, "deliverable_id")?.to_string();
            let template_id = required_str_arg(&args_obj, "template_id")?.to_string();
            let copy_doc_id = optional_str_arg(&args_obj, "copy_doc_id")?.map(ToOwned::to_owned);
            let title = optional_str_arg(&args_obj, "title")?.map(ToOwned::to_owned);
            let path = optional_str_arg(&args_obj, "path")?.map(ToOwned::to_owned);
            let language = optional_str_arg(&args_obj, "language")?.map(ToOwned::to_owned);
            let overwrite_existing = optional_bool_arg(&args_obj, "overwrite_existing")?;
            let turn_ctx = active_turn_context_for(state, auth).await;
            host.instantiate_copy_template(
                &project_dir,
                InstantiateCopyTemplateHostRequest {
                    deliverable_id,
                    template_id,
                    copy_doc_id,
                    title,
                    path,
                    language,
                    overwrite_existing,
                },
                turn_ctx,
            )
            .await
            .map(McpToolPayload::Structured)
            .map_err(|e| McpCallFailure::ToolError(e.to_string()))
        }
        MCP_TOOL_EVALUATE_COPY_GUIDE => {
            reject_unknown_arg_keys(
                &args_obj,
                &[
                    "project_dir",
                    "deliverable_id",
                    "copy_doc_id",
                    "copy_doc_path",
                    "content",
                    "platform_id",
                ],
            )?;
            let project_dir = resolve_optional_authorized_project_dir(auth, raw_project_dir)?;
            let deliverable_id =
                optional_str_arg(&args_obj, "deliverable_id")?.map(ToOwned::to_owned);
            let copy_doc_id = optional_str_arg(&args_obj, "copy_doc_id")?.map(ToOwned::to_owned);
            let copy_doc_path =
                optional_str_arg(&args_obj, "copy_doc_path")?.map(ToOwned::to_owned);
            let content = optional_str_arg(&args_obj, "content")?.map(ToOwned::to_owned);
            let platform_id = optional_str_arg(&args_obj, "platform_id")?.map(ToOwned::to_owned);
            host.evaluate_copy_guide(
                project_dir.as_deref(),
                EvaluateCopyGuideHostRequest {
                    deliverable_id,
                    copy_doc_id,
                    copy_doc_path,
                    content,
                    platform_id,
                },
            )
            .await
            .map(McpToolPayload::Structured)
            .map_err(|e| McpCallFailure::ToolError(e.to_string()))
        }
        MCP_TOOL_TRANSCRIBE_MEDIA => {
            reject_unknown_arg_keys(
                &args_obj,
                &[
                    "project_dir",
                    "composition_id",
                    "media_id",
                    "source_path",
                    "language",
                    "tool_id",
                    "model_path",
                ],
            )?;
            let project_dir = resolve_authorized_project_dir(auth, raw_project_dir)?;
            let request = parse_transcribe_args(&args_obj)?;
            if let Some(raw_path) = request.source_path.as_deref() {
                ensure_session_scoped_media_path(auth, raw_path, "source_path")?;
            }
            let turn_ctx = active_turn_context_for(state, auth).await;
            host.transcribe_media(&project_dir, request, turn_ctx)
                .await
                .map(McpToolPayload::Structured)
                .map_err(|e| McpCallFailure::ToolError(e.to_string()))
        }
        MCP_TOOL_IMPORT_MEDIA => {
            reject_unknown_arg_keys(&args_obj, &["project_dir", "source_path", "media_id"])?;
            let project_dir = resolve_authorized_project_dir(auth, raw_project_dir)?;
            let source_path = required_str_arg(&args_obj, "source_path")?.to_string();
            ensure_session_scoped_media_path(auth, &source_path, "source_path")?;
            let media_id = optional_str_arg(&args_obj, "media_id")?.map(ToOwned::to_owned);
            let turn_ctx = active_turn_context_for(state, auth).await;
            host.import_media(
                &project_dir,
                ImportMediaHostRequest {
                    source_path,
                    media_id,
                },
                turn_ctx,
            )
            .await
            .map(McpToolPayload::Structured)
            .map_err(|e| McpCallFailure::ToolError(e.to_string()))
        }
        MCP_TOOL_MEDIA_STATUS => {
            reject_unknown_arg_keys(&args_obj, &["project_dir"])?;
            let project_dir = resolve_authorized_project_dir(auth, raw_project_dir)?;
            host.media_status(&project_dir)
                .await
                .map(McpToolPayload::Structured)
                .map_err(|e| McpCallFailure::ToolError(e.to_string()))
        }
        MCP_TOOL_RELINK_MEDIA => {
            reject_unknown_arg_keys(&args_obj, &["project_dir", "media_id", "new_source_path"])?;
            let project_dir = resolve_authorized_project_dir(auth, raw_project_dir)?;
            let media_id = required_str_arg(&args_obj, "media_id")?.to_string();
            let new_source_path = required_str_arg(&args_obj, "new_source_path")?.to_string();
            ensure_session_scoped_media_path(auth, &new_source_path, "new_source_path")?;
            let turn_ctx = active_turn_context_for(state, auth).await;
            host.relink_media(
                &project_dir,
                RelinkMediaHostRequest {
                    media_id,
                    new_source_path,
                },
                turn_ctx,
            )
            .await
            .map(McpToolPayload::Structured)
            .map_err(|e| McpCallFailure::ToolError(e.to_string()))
        }
        MCP_TOOL_CONSOLIDATE_MEDIA => {
            reject_unknown_arg_keys(&args_obj, &["project_dir", "media_id"])?;
            let project_dir = resolve_authorized_project_dir(auth, raw_project_dir)?;
            let media_id = optional_str_arg(&args_obj, "media_id")?.map(ToOwned::to_owned);
            let turn_ctx = active_turn_context_for(state, auth).await;
            host.consolidate_media(
                &project_dir,
                ConsolidateMediaHostRequest { media_id },
                turn_ctx,
            )
            .await
            .map(McpToolPayload::Structured)
            .map_err(|e| McpCallFailure::ToolError(e.to_string()))
        }
        MCP_TOOL_EXPORT_START => {
            reject_unknown_arg_keys(
                &args_obj,
                &["project_dir", "deliverable_id", "format", "output_name"],
            )?;
            let project_dir = resolve_authorized_project_dir(auth, raw_project_dir)?;
            let deliverable_id = required_str_arg(&args_obj, "deliverable_id")?.to_string();
            let format = optional_str_arg(&args_obj, "format")?.map(ToOwned::to_owned);
            let output_name = optional_str_arg(&args_obj, "output_name")?.map(ToOwned::to_owned);
            host.export_start(
                &project_dir,
                ExportStartHostRequest {
                    deliverable_id,
                    format,
                    output_name,
                },
            )
            .await
            .map(McpToolPayload::Structured)
            .map_err(|e| McpCallFailure::ToolError(e.to_string()))
        }
        MCP_TOOL_EXPORT_STATUS => {
            reject_unknown_arg_keys(&args_obj, &["project_dir", "job_id"])?;
            let project_dir = resolve_authorized_project_dir(auth, raw_project_dir)?;
            let job_id = optional_str_arg(&args_obj, "job_id")?;
            host.export_status(&project_dir, job_id)
                .await
                .map(McpToolPayload::Structured)
                .map_err(|e| McpCallFailure::ToolError(e.to_string()))
        }
        MCP_TOOL_EXPORT_CANCEL => {
            reject_unknown_arg_keys(&args_obj, &["project_dir", "job_id"])?;
            let project_dir = resolve_authorized_project_dir(auth, raw_project_dir)?;
            let job_id = required_str_arg(&args_obj, "job_id")?;
            host.export_cancel(&project_dir, job_id)
                .await
                .map(McpToolPayload::Structured)
                .map_err(|e| McpCallFailure::ToolError(e.to_string()))
        }
        MCP_TOOL_MEDIA_JOB_STATUS => {
            reject_unknown_arg_keys(&args_obj, &["project_dir", "job_id"])?;
            let project_dir = resolve_authorized_project_dir(auth, raw_project_dir)?;
            let job_id = optional_str_arg(&args_obj, "job_id")?;
            host.media_job_status(&project_dir, job_id)
                .await
                .map(McpToolPayload::Structured)
                .map_err(|e| McpCallFailure::ToolError(e.to_string()))
        }
        MCP_TOOL_MEDIA_JOB_CANCEL => {
            reject_unknown_arg_keys(&args_obj, &["project_dir", "job_id"])?;
            let project_dir = resolve_authorized_project_dir(auth, raw_project_dir)?;
            let job_id = required_str_arg(&args_obj, "job_id")?;
            host.media_job_cancel(&project_dir, job_id)
                .await
                .map(McpToolPayload::Structured)
                .map_err(|e| McpCallFailure::ToolError(e.to_string()))
        }
        MCP_TOOL_GENERATE_IMAGE => {
            reject_unknown_arg_keys(
                &args_obj,
                &[
                    "project_dir",
                    "tool_id",
                    "prompt",
                    "negative_prompt",
                    "width",
                    "height",
                    "aspect_ratio",
                    "seed",
                    "reference_asset_ids",
                    "placement",
                ],
            )?;
            let project_dir = resolve_authorized_project_dir(auth, raw_project_dir)?;
            let mut req_obj = args_obj.clone();
            let _ = req_obj.remove("project_dir");
            let request = parse_image_gen_args(&req_obj)?;
            let turn_ctx = active_turn_context_for(state, auth).await;
            let result = host
                .generate_image(&project_dir, request, turn_ctx)
                .await
                .map_err(|e| McpCallFailure::ToolError(e.to_string()))?;
            serde_json::to_value(result)
                .map(McpToolPayload::Structured)
                .map_err(|err| McpCallFailure::ToolError(err.to_string()))
        }
        MCP_TOOL_MATTE_SEGMENT => {
            reject_unknown_arg_keys(
                &args_obj,
                &[
                    "project_dir",
                    "asset_id",
                    "composition_id",
                    "page_id",
                    "layer_id",
                    "tool_id",
                    "foreground_hint",
                    "apply_mode",
                ],
            )?;
            let project_dir = resolve_authorized_project_dir(auth, raw_project_dir)?;
            let mut stripped = args_obj.clone();
            let _ = stripped.remove("project_dir");
            let req: MatteSegmentRequest = serde_json::from_value(Value::Object(stripped))
                .map_err(|err| {
                    McpCallFailure::ToolError(format!("invalid matte_segment arguments: {err}"))
                })?;
            req.validate()
                .map_err(|err| McpCallFailure::ToolError(err.to_string()))?;
            let turn_ctx = active_turn_context_for(state, auth).await;
            let result = host
                .matte_segment(&project_dir, req, turn_ctx)
                .await
                .map_err(|e| McpCallFailure::ToolError(e.to_string()))?;
            let structured = serde_json::to_value(result)
                .map_err(|err| McpCallFailure::ToolError(err.to_string()))?;
            Ok(McpToolPayload::Structured(structured))
        }
        MCP_TOOL_AUDIO_SYNTH => {
            reject_unknown_arg_keys(
                &args_obj,
                &[
                    "project_dir",
                    "text",
                    "copy_doc_path",
                    "language",
                    "tool_id",
                    "voice_id",
                    "speed",
                    "deliverable_id",
                    "track_id",
                    "timeline_start_ticks",
                ],
            )?;
            let project_dir = resolve_authorized_project_dir(auth, raw_project_dir)?;
            let mut req_obj = args_obj.clone();
            let _ = req_obj.remove("project_dir");
            let request: AudioSynthRequest = serde_json::from_value(Value::Object(req_obj))
                .map_err(|e| {
                    McpCallFailure::ToolError(format!("invalid audio_synth arguments: {e}"))
                })?;
            request
                .validate()
                .map_err(|e| McpCallFailure::ToolError(e.to_string()))?;
            let turn_ctx = active_turn_context_for(state, auth).await;
            let result = host
                .audio_synth(&project_dir, request, turn_ctx)
                .await
                .map_err(|e| McpCallFailure::ToolError(e.to_string()))?;
            let structured = serde_json::to_value(&result)
                .map_err(|e| McpCallFailure::ToolError(e.to_string()))?;
            Ok(McpToolPayload::Structured(structured))
        }
        MCP_TOOL_VIDEO_GEN => {
            reject_unknown_arg_keys(
                &args_obj,
                &[
                    "project_dir",
                    "tool_id",
                    "prompt",
                    "reference_image_asset_id",
                    "end_frame_asset_id",
                    "aspect_ratio",
                    "duration_secs",
                    "seed",
                    "deliverable_id",
                    "track_id",
                    "timeline_start_ticks",
                ],
            )?;
            let project_dir = resolve_authorized_project_dir(auth, raw_project_dir)?;
            let mut req_obj = args_obj.clone();
            let _ = req_obj.remove("project_dir");
            let request: VideoGenRequest = serde_json::from_value(Value::Object(req_obj))
                .map_err(|err| {
                    McpCallFailure::ToolError(format!("invalid video_gen arguments: {err}"))
                })?;
            request
                .validate()
                .map_err(|err| McpCallFailure::ToolError(err.to_string()))?;
            let turn_ctx = active_turn_context_for(state, auth).await;
            host.video_gen(&project_dir, request, turn_ctx)
                .await
                .map(McpToolPayload::Structured)
                .map_err(|e| McpCallFailure::ToolError(e.to_string()))
        }
        MCP_TOOL_INPAINT_EDIT => {
            reject_unknown_arg_keys(
                &args_obj,
                &[
                    "project_dir",
                    "asset_id",
                    "composition_id",
                    "page_id",
                    "layer_id",
                    "tool_id",
                    "mask",
                    "prompt",
                    "seed",
                    "apply_mode",
                ],
            )?;
            let project_dir = resolve_authorized_project_dir(auth, raw_project_dir)?;
            let mut req_map = args_obj.clone();
            let _ = req_map.remove("project_dir");
            let request: InpaintEditRequest = serde_json::from_value(Value::Object(req_map))
                .map_err(|err| {
                    McpCallFailure::ToolError(format!("invalid inpaint_edit request: {err}"))
                })?;
            let turn_ctx = active_turn_context_for(state, auth).await;
            host.inpaint_edit(&project_dir, request, turn_ctx)
                .await
                .map(McpToolPayload::Structured)
                .map_err(|e| McpCallFailure::ToolError(e.to_string()))
        }
        MCP_TOOL_UNDO => {
            reject_unknown_arg_keys(&args_obj, &["project_dir"])?;
            let project_dir = resolve_authorized_project_dir(auth, raw_project_dir)?;
            let turn_ctx = active_turn_context_for(state, auth).await;
            host.undo(&project_dir, turn_ctx)
                .await
                .map(McpToolPayload::Structured)
                .map_err(|e| McpCallFailure::ToolError(e.to_string()))
        }
        MCP_TOOL_REDO => {
            reject_unknown_arg_keys(&args_obj, &["project_dir"])?;
            let project_dir = resolve_authorized_project_dir(auth, raw_project_dir)?;
            let turn_ctx = active_turn_context_for(state, auth).await;
            host.redo(&project_dir, turn_ctx)
                .await
                .map(McpToolPayload::Structured)
                .map_err(|e| McpCallFailure::ToolError(e.to_string()))
        }
        MCP_TOOL_LIST_SNAPSHOTS => {
            reject_unknown_arg_keys(&args_obj, &["project_dir"])?;
            let project_dir = resolve_authorized_project_dir(auth, raw_project_dir)?;
            host.list_snapshots(&project_dir)
                .await
                .map(McpToolPayload::Structured)
                .map_err(|e| McpCallFailure::ToolError(e.to_string()))
        }
        MCP_TOOL_CREATE_SNAPSHOT => {
            reject_unknown_arg_keys(&args_obj, &["project_dir", "label"])?;
            let project_dir = resolve_authorized_project_dir(auth, raw_project_dir)?;
            let label = optional_str_arg(&args_obj, "label")?.map(ToOwned::to_owned);
            host.create_snapshot(&project_dir, CreateSnapshotHostRequest { label })
                .await
                .map(McpToolPayload::Structured)
                .map_err(|e| McpCallFailure::ToolError(e.to_string()))
        }
        MCP_TOOL_RESTORE_SNAPSHOT => {
            reject_unknown_arg_keys(&args_obj, &["project_dir", "snapshot_id"])?;
            let project_dir = resolve_authorized_project_dir(auth, raw_project_dir)?;
            let snapshot_id = required_str_arg(&args_obj, "snapshot_id")?.to_string();
            let turn_ctx = active_turn_context_for(state, auth).await;
            host.restore_snapshot(
                &project_dir,
                RestoreSnapshotHostRequest { snapshot_id },
                turn_ctx,
            )
            .await
            .map(McpToolPayload::Structured)
            .map_err(|e| McpCallFailure::ToolError(e.to_string()))
        }
        MCP_TOOL_CREATE_BRAND_KIT => {
            reject_unknown_arg_keys(
                &args_obj,
                &[
                    "project_dir",
                    "id",
                    "name",
                    "version",
                    "description",
                    "palette",
                    "typography",
                    "font_sizes",
                    "logo_path",
                    "voice_notes",
                    "overwrite",
                ],
            )?;
            let project_dir = resolve_authorized_project_dir(auth, raw_project_dir)?;
            if let Some(raw) = raw_project_dir {
                let _ = crate::mcp_plugins::ensure_non_symlink_directory(Path::new(raw))
                    .map_err(|err| McpCallFailure::ToolError(err.to_string()))?;
            }
            let request = parse_create_brand_kit_args(&args_obj)?;
            host.create_brand_kit(&project_dir, request)
                .await
                .map(McpToolPayload::Structured)
                .map_err(|e| McpCallFailure::ToolError(e.to_string()))
        }
        MCP_TOOL_LIST_PROJECTS => {
            reject_unknown_arg_keys(&args_obj, &["project_dir"])?;
            let _ = resolve_optional_authorized_project_dir(auth, raw_project_dir)?;
            host.list_projects()
                .await
                .map(McpToolPayload::Structured)
                .map_err(|e| McpCallFailure::ToolError(e.to_string()))
        }
        MCP_TOOL_CREATE_PROJECT => {
            reject_unknown_arg_keys(&args_obj, &["name"])?;
            let name = required_str_arg(&args_obj, "name")?.to_string();
            host.create_project(CreateProjectHostRequest { name })
                .await
                .map(McpToolPayload::Structured)
                .map_err(|e| McpCallFailure::ToolError(e.to_string()))
        }
        MCP_TOOL_OPEN_PROJECT => {
            reject_unknown_arg_keys(&args_obj, &["project_dir"])?;
            let project_dir = required_str_arg(&args_obj, "project_dir")?.to_string();
            host.open_project(OpenProjectHostRequest { project_dir })
                .await
                .map(McpToolPayload::Structured)
                .map_err(|e| McpCallFailure::ToolError(e.to_string()))
        }
        MCP_TOOL_SWITCH_PROJECT => {
            reject_unknown_arg_keys(&args_obj, &["project_dir"])?;
            let project_dir = required_str_arg(&args_obj, "project_dir")?.to_string();
            host.switch_project(SwitchProjectHostRequest { project_dir })
                .await
                .map(McpToolPayload::Structured)
                .map_err(|e| McpCallFailure::ToolError(e.to_string()))
        }
        MCP_TOOL_DELETE_PROJECT => {
            reject_unknown_arg_keys(&args_obj, &["project_dir", "confirm_title"])?;
            let project_dir = required_str_arg(&args_obj, "project_dir")?.to_string();
            let confirm_title = required_str_arg(&args_obj, "confirm_title")?.to_string();
            if let RequestAuth::McpSession {
                project_dir: scoped_dir,
                thread_id: _,
            } = auth
            {
                let canonical_target =
                    crate::mcp_projects::validate_existing_project_dir_no_symlinks(&project_dir)
                        .map_err(|e| McpCallFailure::ToolError(e.to_string()))?;
                if canonical_target == *scoped_dir {
                    return Err(McpCallFailure::ToolError(
                        "cannot delete the MCP session token's own bound Project".to_string(),
                    ));
                }
            }
            host.delete_project(DeleteProjectHostRequest {
                project_dir,
                confirm_title,
            })
            .await
            .map(McpToolPayload::Structured)
            .map_err(|e| McpCallFailure::ToolError(e.to_string()))
        }
        MCP_TOOL_INSPECT_LAYOUT_DIAGNOSTICS => {
            reject_unknown_arg_keys(
                &args_obj,
                &[
                    "project_dir",
                    "deliverable_id",
                    "target",
                    "page_index",
                    "ticks",
                ],
            )?;
            let project_dir = resolve_authorized_project_dir(auth, raw_project_dir)?;
            let deliverable_id = required_str_arg(&args_obj, "deliverable_id")?.to_string();
            let target = parse_render_frame_target(MCP_TOOL_INSPECT_LAYOUT_DIAGNOSTICS, &args_obj)?;
            let req = InspectLayoutDiagnosticsRequest {
                deliverable_id,
                target,
            };
            let result = host
                .inspect_layout_diagnostics(&project_dir, req)
                .await
                .map_err(|e| McpCallFailure::ToolError(e.to_string()))?;
            let val = serde_json::to_value(result).map_err(|e| {
                McpCallFailure::ToolError(format!("failed to serialize layout diagnostics: {e}"))
            })?;
            Ok(McpToolPayload::Structured(val))
        }
        other => Err(McpCallFailure::UnknownTool(other.to_string())),
    }
}

fn resolve_authorized_project_dir(
    auth: &RequestAuth,
    raw_project_dir: Option<&str>,
) -> Result<PathBuf, McpCallFailure> {
    match auth {
        RequestAuth::Daemon => {
            let Some(raw) = raw_project_dir else {
                return Err(McpCallFailure::ToolError(
                    "missing required `project_dir` argument".to_string(),
                ));
            };
            let path = PathBuf::from(raw);
            validate_no_traversal(&path)
                .map_err(|err| McpCallFailure::ToolError(err.to_string()))?;
            Ok(path)
        }
        RequestAuth::McpSession {
            project_dir: scoped_dir,
            thread_id: _,
        } => {
            if let Some(raw) = raw_project_dir {
                let candidate = PathBuf::from(raw);
                validate_no_traversal(&candidate)
                    .map_err(|err| McpCallFailure::ToolError(err.to_string()))?;
                let canonical = fs::canonicalize(&candidate).map_err(|err| {
                    McpCallFailure::ToolError(format!(
                        "invalid project_dir `{}`: {err}",
                        candidate.display()
                    ))
                })?;
                if canonical != *scoped_dir {
                    return Err(McpCallFailure::ToolError(
                        "MCP session token is scoped strictly to its bound Project directory"
                            .to_string(),
                    ));
                }
            }
            Ok(scoped_dir.clone())
        }
    }
}

fn copy_doc_json(rel_path: &str, content: &str) -> Value {
    json!({
        "path": rel_path,
        "content": content,
        "bytes": content.len(),
        "sha256": sha256_bytes(content.as_bytes()),
    })
}

fn load_transcripts(
    canonical_project: &Path,
    media_id: Option<&str>,
    path: Option<&str>,
) -> Result<Vec<Value>, AcpError> {
    let limits = ParseLimits {
        max_bytes: MAX_COPY_DOC_BYTES,
        max_depth: 32,
    };

    if let Some(rel_path) = path {
        let resolved =
            resolve_project_asset_path(canonical_project, rel_path).map_err(|err| match &err {
                zonda_doc::DocError::Io { source, .. }
                    if source.kind() == std::io::ErrorKind::NotFound =>
                {
                    AcpError::HostNotFound {
                        reason: format!("transcript `{rel_path}` not found"),
                    }
                }
                _ => AcpError::HostRejected {
                    reason: err.to_string(),
                },
            })?;
        let sym_meta = fs::symlink_metadata(&resolved).map_err(|source| AcpError::Io {
            path: resolved.clone(),
            source,
        })?;
        if sym_meta.file_type().is_symlink() || !sym_meta.is_file() {
            return Err(AcpError::PathTraversal { path: resolved });
        }
        let bytes = read_bounded_file(&resolved, limits).map_err(|err| AcpError::HostRejected {
            reason: err.to_string(),
        })?;
        let text =
            std::str::from_utf8(&bytes).map_err(|source| AcpError::InvalidUtf8 { source })?;
        return Ok(vec![json!({
            "path": rel_path,
            "media_id": media_id,
            "content": text,
            "bytes": bytes.len(),
            "sha256": sha256_bytes(&bytes),
        })]);
    }

    let Some(canonical_assets) =
        verify_existing_child_within_root(canonical_project, ASSETS_DIR_NAME).map_err(|err| {
            AcpError::HostRejected {
                reason: err.to_string(),
            }
        })?
    else {
        return Ok(Vec::new());
    };
    if !canonical_assets.is_dir() {
        return Ok(Vec::new());
    }

    let Some(canonical_transcripts) =
        verify_existing_child_within_root(&canonical_assets, TRANSCRIPTS_SUBDIR).map_err(
            |err| AcpError::HostRejected {
                reason: err.to_string(),
            },
        )?
    else {
        return Ok(Vec::new());
    };
    let transcripts_sym =
        fs::symlink_metadata(canonical_assets.join(TRANSCRIPTS_SUBDIR)).map_err(|source| {
            AcpError::Io {
                path: canonical_assets.join(TRANSCRIPTS_SUBDIR),
                source,
            }
        })?;
    if transcripts_sym.file_type().is_symlink() || !canonical_transcripts.is_dir() {
        return Err(AcpError::PathTraversal {
            path: canonical_assets.join(TRANSCRIPTS_SUBDIR),
        });
    }

    let mut entries: Vec<(String, PathBuf)> = Vec::new();
    let read_dir = fs::read_dir(&canonical_transcripts).map_err(|source| AcpError::Io {
        path: canonical_transcripts.clone(),
        source,
    })?;
    for entry_res in read_dir {
        let entry = entry_res.map_err(|source| AcpError::Io {
            path: canonical_transcripts.clone(),
            source,
        })?;
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            return Err(AcpError::PathTraversal { path: entry.path() });
        };
        if name_str.starts_with('.') {
            continue;
        }
        entries.push((name_str.to_string(), entry.path()));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));

    let mut results = Vec::new();
    for (file_name, entry_path) in entries {
        let sym_meta = fs::symlink_metadata(&entry_path).map_err(|source| AcpError::Io {
            path: entry_path.clone(),
            source,
        })?;
        if sym_meta.file_type().is_symlink() {
            return Err(AcpError::PathTraversal { path: entry_path });
        }
        if !sym_meta.is_file() {
            continue;
        }
        let canonical_file = fs::canonicalize(&entry_path).map_err(|source| AcpError::Io {
            path: entry_path.clone(),
            source,
        })?;
        if !canonical_file.starts_with(&canonical_transcripts) {
            return Err(AcpError::PathTraversal { path: entry_path });
        }

        let ext = canonical_file
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("");
        if !TRANSCRIPT_EXTENSIONS.contains(&ext) {
            continue;
        }
        let stem = canonical_file
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        if let Some(target_id) = media_id
            && stem != target_id
        {
            continue;
        }
        if results.len() >= MAX_TRANSCRIPT_FILES {
            break;
        }

        let bytes =
            read_bounded_file(&canonical_file, limits).map_err(|err| AcpError::HostRejected {
                reason: err.to_string(),
            })?;
        let text =
            std::str::from_utf8(&bytes).map_err(|source| AcpError::InvalidUtf8 { source })?;
        results.push(json!({
            "path": format!("{ASSETS_DIR_NAME}/{TRANSCRIPTS_SUBDIR}/{file_name}"),
            "media_id": stem,
            "content": text,
            "bytes": bytes.len(),
            "sha256": sha256_bytes(&bytes),
        }));
    }

    Ok(results)
}

fn map_daemon_error(err: DaemonError) -> AcpError {
    match err {
        DaemonError::Acp(acp_err) => acp_err,
        DaemonError::Doc(zonda_doc::DocError::PathTraversal { path }) => {
            AcpError::PathTraversal { path }
        }
        DaemonError::Engine(zonda_engine::EngineError::NotFound { kind, id }) => {
            AcpError::HostNotFound {
                reason: format!("{kind} `{id}` not found"),
            }
        }
        other => AcpError::HostRejected {
            reason: other.to_string(),
        },
    }
}

fn mcp_jsonrpc_ok(id: Value, result: Value) -> Response {
    (
        StatusCode::OK,
        Json(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": result
        })),
    )
        .into_response()
}

fn mcp_jsonrpc_error(id: Option<Value>, code: i64, message: String) -> Response {
    (
        StatusCode::OK,
        Json(json!({
            "jsonrpc": "2.0",
            "id": id.unwrap_or(Value::Null),
            "error": {
                "code": code,
                "message": message
            }
        })),
    )
        .into_response()
}

fn mcp_tool_ok(structured: Value) -> Value {
    let text = serde_json::to_string_pretty(&structured).unwrap_or_else(|_| "{}".to_string());
    json!({
        "content": [
            {
                "type": "text",
                "text": text
            }
        ],
        "structuredContent": structured,
        "isError": false
    })
}

fn mcp_tool_render_frame_ok(result: RenderFrameResult) -> Value {
    let RenderFrameResult {
        project_dir,
        deliverable_id,
        composition_id,
        target,
        show_safe_zones,
        width,
        height,
        relative_path,
        output_path,
        mime_type,
        png_bytes,
        sha256,
        png_base64,
        diagnostics,
    } = result;

    let structured = json!({
        "project_dir": project_dir,
        "deliverable_id": deliverable_id,
        "composition_id": composition_id,
        "target": target,
        "show_safe_zones": show_safe_zones,
        "width": width,
        "height": height,
        "relative_path": relative_path,
        "output_path": output_path,
        "mime_type": mime_type,
        "png_bytes": png_bytes,
        "sha256": sha256,
        "inline_image_omitted": png_base64.is_none(),
        "diagnostics": diagnostics,
    });
    let text = serde_json::to_string_pretty(&structured).unwrap_or_else(|_| "{}".to_string());

    let mut content = Vec::with_capacity(2);
    if let Some(b64) = png_base64 {
        content.push(json!({
            "type": "image",
            "data": b64,
            "mimeType": "image/png"
        }));
    }
    content.push(json!({
        "type": "text",
        "text": text
    }));

    json!({
        "content": content,
        "structuredContent": structured,
        "isError": false
    })
}

fn mcp_tool_err(message: String) -> Value {
    json!({
        "content": [
            {
                "type": "text",
                "text": message
            }
        ],
        "isError": true
    })
}

fn validate_render_deliverable_id(deliverable_id: &str) -> Result<(), AcpError> {
    validate_identifier(deliverable_id, "deliverable_id").map_err(|err| {
        AcpError::HostRejected {
            reason: err.to_string(),
        }
    })?;
    if deliverable_id.contains("..") {
        return Err(AcpError::HostRejected {
            reason: "deliverable_id cannot contain parent-directory traversal segments".to_string(),
        });
    }
    Ok(())
}

fn ensure_checked_qa_cache_dir(canonical_project_dir: &Path) -> Result<PathBuf, AcpError> {
    let (internals, _) =
        crate::mcp_plugins::ensure_checked_non_symlink_subdir(canonical_project_dir, INTERNALS_DIR_NAME)
            .map_err(map_daemon_error)?;
    let (cache, _) =
        crate::mcp_plugins::ensure_checked_non_symlink_subdir(&internals, CACHE_DIR_NAME)
            .map_err(map_daemon_error)?;
    crate::mcp_plugins::ensure_checked_non_symlink_subdir(&cache, QA_CACHE_DIR_NAME)
        .map(|(dir, _)| dir)
        .map_err(map_daemon_error)
}

fn sanitize_qa_slug(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.chars() {
        if out.len() >= MAX_QA_SLUG_CHARS {
            break;
        }
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        "deliverable".to_string()
    } else {
        out
    }
}

/// Change this when the bundled faces change, so PNGs rendered with the old ones are not reused.
const QA_BUNDLED_FACES: &str = "liberation-sans-serif-mono";

fn build_snapshot_qa_png_filename(
    snapshot_id: &str,
    payload_sha256: &str,
    deliverable_id: &str,
    target: RenderFrameTarget,
    show_safe_zones: bool,
    fonts: &ProjectFonts,
) -> String {
    let snap_slug = sanitize_qa_slug(snapshot_id);
    let deliv_slug = sanitize_qa_slug(deliverable_id);
    let target_tag = match target {
        RenderFrameTarget::Page { page_index } => format!("p{page_index}"),
        RenderFrameTarget::Tick { ticks } => format!("t{ticks}"),
    };
    let guides_tag = if show_safe_zones { "safe" } else { "clean" };
    let mut key_material = format!(
        "{snapshot_id}\0{payload_sha256}\0{deliverable_id}\0{target_tag}\0{guides_tag}\0{QA_BUNDLED_FACES}"
    );
    for font_sha256 in fonts.content_hashes() {
        key_material.push('\0');
        key_material.push_str(font_sha256);
    }
    let digest = sha256_bytes(key_material.as_bytes());
    let short_hash = &digest[..12.min(digest.len())];
    format!("qa-snap-{snap_slug}-{deliv_slug}-{target_tag}-{guides_tag}-{short_hash}.png")
}

fn build_qa_png_filename(
    deliverable_id: &str,
    target: RenderFrameTarget,
    show_safe_zones: bool,
) -> String {
    let slug = sanitize_qa_slug(deliverable_id);
    let target_tag = match target {
        RenderFrameTarget::Page { page_index } => format!("p{page_index}"),
        RenderFrameTarget::Tick { ticks } => format!("t{ticks}"),
    };
    let guides_tag = if show_safe_zones { "safe" } else { "clean" };
    let pid = std::process::id();
    let seq = QA_RENDER_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut rand_bytes = [0u8; 4];
    let _ = getrandom::fill(&mut rand_bytes);
    let suffix = u32::from_le_bytes(rand_bytes);
    format!("qa-{slug}-{target_tag}-{guides_tag}-{pid}-{seq}-{suffix:08x}.png")
}

const BASE64_TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub(crate) fn encode_base64_standard(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3).saturating_mul(4));
    let (chunks, rem) = input.as_chunks::<3>();
    for &[a, b, c] in chunks {
        let n = (u32::from(a) << 16) | (u32::from(b) << 8) | u32::from(c);
        let c0 = BASE64_TABLE
            .get(((n >> 18) & 0x3F) as usize)
            .copied()
            .unwrap_or(b'A');
        let c1 = BASE64_TABLE
            .get(((n >> 12) & 0x3F) as usize)
            .copied()
            .unwrap_or(b'A');
        let c2 = BASE64_TABLE
            .get(((n >> 6) & 0x3F) as usize)
            .copied()
            .unwrap_or(b'A');
        let c3 = BASE64_TABLE
            .get((n & 0x3F) as usize)
            .copied()
            .unwrap_or(b'A');
        out.push(char::from(c0));
        out.push(char::from(c1));
        out.push(char::from(c2));
        out.push(char::from(c3));
    }
    match rem {
        [a] => {
            let n = u32::from(*a) << 16;
            let c0 = BASE64_TABLE
                .get(((n >> 18) & 0x3F) as usize)
                .copied()
                .unwrap_or(b'A');
            let c1 = BASE64_TABLE
                .get(((n >> 12) & 0x3F) as usize)
                .copied()
                .unwrap_or(b'A');
            out.push(char::from(c0));
            out.push(char::from(c1));
            out.push('=');
            out.push('=');
        }
        [a, b] => {
            let n = (u32::from(*a) << 16) | (u32::from(*b) << 8);
            let c0 = BASE64_TABLE
                .get(((n >> 18) & 0x3F) as usize)
                .copied()
                .unwrap_or(b'A');
            let c1 = BASE64_TABLE
                .get(((n >> 12) & 0x3F) as usize)
                .copied()
                .unwrap_or(b'A');
            let c2 = BASE64_TABLE
                .get(((n >> 6) & 0x3F) as usize)
                .copied()
                .unwrap_or(b'A');
            out.push(char::from(c0));
            out.push(char::from(c1));
            out.push(char::from(c2));
            out.push('=');
        }
        _ => {}
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_rfc4648_vectors() {
        assert_eq!(encode_base64_standard(b""), "");
        assert_eq!(encode_base64_standard(b"f"), "Zg==");
        assert_eq!(encode_base64_standard(b"fo"), "Zm8=");
        assert_eq!(encode_base64_standard(b"foo"), "Zm9v");
        assert_eq!(encode_base64_standard(b"foob"), "Zm9vYg==");
        assert_eq!(encode_base64_standard(b"fooba"), "Zm9vYmE=");
        assert_eq!(encode_base64_standard(b"foobar"), "Zm9vYmFy");
        assert_eq!(
            encode_base64_standard(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]),
            "iVBORw0KGgo="
        );
    }

    #[test]
    fn parse_render_frame_target_validates_strictly() {
        let obj = json!({ "target": { "kind": "page", "page_index": 2 } });
        assert_eq!(
            parse_render_frame_target(MCP_TOOL_RENDER_FRAME, obj.as_object().expect("obj")).ok(),
            Some(RenderFrameTarget::Page { page_index: 2 })
        );

        let obj = json!({ "target": { "kind": "tick", "ticks": 352_800_000_i64 } });
        assert_eq!(
            parse_render_frame_target(MCP_TOOL_RENDER_FRAME, obj.as_object().expect("obj")).ok(),
            Some(RenderFrameTarget::Tick { ticks: 352_800_000 })
        );

        let obj = json!({ "target": { "page_index": 0 } });
        assert_eq!(
            parse_render_frame_target(MCP_TOOL_RENDER_FRAME, obj.as_object().expect("obj")).ok(),
            Some(RenderFrameTarget::Page { page_index: 0 })
        );

        let obj = json!({ "target": { "ticks": 0 } });
        assert_eq!(
            parse_render_frame_target(MCP_TOOL_RENDER_FRAME, obj.as_object().expect("obj")).ok(),
            Some(RenderFrameTarget::Tick { ticks: 0 })
        );

        let obj = json!({ "target": { "kind": null, "page_index": 0 } });
        assert_eq!(
            parse_render_frame_target(MCP_TOOL_RENDER_FRAME, obj.as_object().expect("obj")).ok(),
            Some(RenderFrameTarget::Page { page_index: 0 })
        );

        let obj = json!({ "target": { "kind": null, "ticks": 0 } });
        assert_eq!(
            parse_render_frame_target(MCP_TOOL_RENDER_FRAME, obj.as_object().expect("obj")).ok(),
            Some(RenderFrameTarget::Tick { ticks: 0 })
        );

        let obj = json!({ "page_index": 1 });
        assert_eq!(
            parse_render_frame_target(MCP_TOOL_RENDER_FRAME, obj.as_object().expect("obj")).ok(),
            Some(RenderFrameTarget::Page { page_index: 1 })
        );

        let obj = json!({ "ticks": 705_600_000_i64 });
        assert_eq!(
            parse_render_frame_target(MCP_TOOL_RENDER_FRAME, obj.as_object().expect("obj")).ok(),
            Some(RenderFrameTarget::Tick { ticks: 705_600_000 })
        );

        // Missing target must name the specific MCP tool in the error message.
        let empty = json!({});
        let err = parse_render_frame_target(
            MCP_TOOL_INSPECT_LAYOUT_DIAGNOSTICS,
            empty.as_object().expect("obj"),
        )
        .expect_err("missing target must fail");
        match err {
            McpCallFailure::ToolError(msg) => {
                assert!(
                    msg.contains(MCP_TOOL_INSPECT_LAYOUT_DIAGNOSTICS)
                        && !msg.contains(MCP_TOOL_RENDER_FRAME),
                    "expected tool-specific error message, got: {msg}"
                );
            }
            _ => panic!("expected ToolError"),
        }

        // Reject floats, negatives, conflicts, unknown keys, missing targets.
        for bad in [
            json!({}),
            json!({ "ticks": 1.5 }),
            json!({ "ticks": -10 }),
            json!({ "page_index": -1 }),
            json!({ "page_index": 0, "ticks": 0 }),
            json!({ "target": { "kind": "page", "page_index": 0 }, "page_index": 0 }),
            json!({ "target": { "kind": "page", "page_index": 0, "extra": 1 } }),
            json!({ "target": { "kind": "other", "page_index": 0 } }),
            json!({ "target": "page:0" }),
        ] {
            assert!(
                parse_render_frame_target(MCP_TOOL_RENDER_FRAME, bad.as_object().expect("obj"))
                    .is_err(),
                "expected error for `{bad}`"
            );
        }
    }

    #[test]
    fn session_scoped_media_path_restricts_access_to_bound_project() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let project = tmp.path().join("project");
        fs::create_dir_all(&project).expect("create project dir");
        let inside = project.join("asset.png");
        fs::write(&inside, b"inside").expect("write inside asset");
        let outside = tmp.path().join("secret.png");
        fs::write(&outside, b"secret").expect("write outside asset");
        let canonical_project = fs::canonicalize(&project).expect("canonical project");

        let session_auth = RequestAuth::McpSession {
            project_dir: canonical_project,
            thread_id: "thread-1".to_string(),
        };
        assert!(
            ensure_session_scoped_media_path(
                &session_auth,
                &inside.to_string_lossy(),
                "source_path"
            )
            .is_ok()
        );
        assert!(
            ensure_session_scoped_media_path(
                &session_auth,
                &outside.to_string_lossy(),
                "source_path"
            )
            .is_err(),
            "session-scoped token must not read media outside its bound Project"
        );
        assert!(
            ensure_session_scoped_media_path(&session_auth, "relative.png", "source_path").is_err(),
            "session-scoped token must require absolute paths"
        );
        assert!(
            ensure_session_scoped_media_path(
                &RequestAuth::Daemon,
                &outside.to_string_lossy(),
                "source_path"
            )
            .is_ok(),
            "daemon bearer token may import arbitrary absolute local files"
        );
    }

    #[test]
    fn snapshot_qa_png_filename_is_deterministic_and_avoids_slug_collisions() {
        let sha_a = "a".repeat(64);
        let sha_b = "b".repeat(64);
        let a1 = build_snapshot_qa_png_filename(
            "snap-000001",
            &sha_a,
            "deliv-carousel",
            RenderFrameTarget::Page { page_index: 0 },
            false,
            &ProjectFonts::default(),
        );
        let a2 = build_snapshot_qa_png_filename(
            "snap-000001",
            &sha_a,
            "deliv-carousel",
            RenderFrameTarget::Page { page_index: 0 },
            false,
            &ProjectFonts::default(),
        );
        let b = build_snapshot_qa_png_filename(
            "snap-000001",
            &sha_a,
            "deliv-carousel",
            RenderFrameTarget::Page { page_index: 1 },
            false,
            &ProjectFonts::default(),
        );
        let c = build_snapshot_qa_png_filename(
            "snap-000001",
            &sha_a,
            "deliv-carousel",
            RenderFrameTarget::Page { page_index: 0 },
            true,
            &ProjectFonts::default(),
        );
        let d = build_snapshot_qa_png_filename(
            "snap-000002",
            &sha_a,
            "deliv-carousel",
            RenderFrameTarget::Page { page_index: 0 },
            false,
            &ProjectFonts::default(),
        );
        let e = build_snapshot_qa_png_filename(
            "snap-000001",
            &sha_b,
            "deliv-carousel",
            RenderFrameTarget::Page { page_index: 0 },
            false,
            &ProjectFonts::default(),
        );
        assert_eq!(a1, a2, "identical snapshot render inputs must reuse filename");
        assert_ne!(a1, b);
        assert_ne!(a1, c);
        assert_ne!(a1, d);
        assert_ne!(
            a1, e,
            "recreating history.db with reused snap-000001 and different payload_sha256 must not collide"
        );
    }

    #[test]
    fn snapshot_qa_png_filename_changes_with_the_loaded_project_fonts() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let (dir, project) = zonda_doc::init_project_in_dir(
            &tmp.path().join("fonts"),
            "Fonts",
            "2026-12-20T00:00:00Z",
        )
        .expect("init project");
        let file_name_with = |font: &str| {
            let source = tmp.path().join(font);
            fs::copy(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../tests/fixtures/fonts")
                    .join(font),
                &source,
            )
            .expect("copy font fixture");
            let media = zonda_media::smart_media_import(
                &dir,
                &source,
                "media-font",
                zonda_media::ImportOptions::default(),
            )
            .expect("import font");
            let mut project = project.clone();
            project.media.insert(media.id.clone(), media);
            let fonts = ProjectFonts::load(&dir, &project);
            assert_eq!(fonts.content_hashes().count(), 1);
            build_snapshot_qa_png_filename(
                "snap-000001",
                &"a".repeat(64),
                "deliv-carousel",
                RenderFrameTarget::Page { page_index: 0 },
                false,
                &fonts,
            )
        };
        // Both fonts have the same family name, so only their content tells them apart.
        let block = file_name_with("zonda-fixture-block.ttf");
        assert_eq!(block, file_name_with("zonda-fixture-block.ttf"));
        assert_ne!(block, file_name_with("zonda-fixture-block-alt.ttf"));
    }

    #[tokio::test]
    async fn render_frame_ignores_and_overwrites_poisoned_or_mismatched_cached_snapshot() {
        use zonda_doc::{
            ColorRgba, Composition, Deliverable, ExportFormat, Page, Project, save_project_dir,
        };
        use zonda_engine::ProjectEngine;
        use zonda_render::{RgbaImageBuffer, encode_jpg_bytes};

        let tmp = tempfile::TempDir::new().expect("tempdir");
        let cfg_dir = tmp.path().join("cfg");
        let proj_dir = tmp.path().join("proj");
        fs::create_dir_all(&cfg_dir).expect("create cfg");
        fs::create_dir_all(&proj_dir).expect("create proj");

        let mut project = Project::new("Cache Guard", "2026-12-20T00:00:00Z").expect("project");
        project.compositions.insert(
            "comp-card".to_string(),
            Composition {
                id: "comp-card".to_string(),
                name: "Card".to_string(),
                body: CompositionKind::Static {
                    pages: vec![Page {
                        id: "page-1".to_string(),
                        name: "Slide 1".to_string(),
                        width: 64,
                        height: 48,
                        background: ColorRgba::from_u8(20, 40, 80, 255),
                        layers: Vec::new(),
                    }],
                },
            },
        );
        project.deliverables.insert(
            "deliv-card".to_string(),
            Deliverable {
                id: "deliv-card".to_string(),
                name: "Card PNG".to_string(),
                composition_id: "comp-card".to_string(),
                format: ExportFormat::Png,
                width: 64,
                height: 48,
                copy_docs: Vec::new(),
            },
        );
        save_project_dir(&proj_dir, &project).expect("save project");

        let canonical_dir = fs::canonicalize(&proj_dir).expect("canonical project");
        let mut engine = ProjectEngine::open(&canonical_dir).expect("open engine");
        let snap = engine
            .create_auto_snapshot(Some("before-turn"), "2026-12-20T00:00:01Z".to_string())
            .expect("create snapshot");
        drop(engine);

        let target = RenderFrameTarget::Page { page_index: 0 };
        let file_name = build_snapshot_qa_png_filename(
            &snap.snapshot_id,
            &snap.payload_sha256,
            "deliv-card",
            target,
            false,
            &ProjectFonts::default(),
        );
        let qa_dir = canonical_dir
            .join(INTERNALS_DIR_NAME)
            .join(CACHE_DIR_NAME)
            .join(QA_CACHE_DIR_NAME);
        fs::create_dir_all(&qa_dir).expect("create qa cache dir");
        let cached_path = qa_dir.join(&file_name);

        let host = DaemonAgentHost::new(AppState::new_for_test(cfg_dir, tmp.path().to_path_buf()));

        // 1. Poison the cache path with a valid 1x1 JPEG — `render_frame` must reject the
        //    non-PNG signature, re-render the real 64x48 snapshot, and overwrite atomically.
        let one_by_one = RgbaImageBuffer::new(1, 1, vec![255, 0, 0, 255]).expect("1x1 rgba");
        let fake_jpeg = encode_jpg_bytes(&one_by_one, 85).expect("encode 1x1 jpeg");
        assert!(!fake_jpeg.starts_with(PNG_SIGNATURE));
        fs::write(&cached_path, &fake_jpeg).expect("write poisoned jpeg");

        let res = host
            .render_frame(
                &canonical_dir,
                RenderFrameRequest {
                    deliverable_id: "deliv-card".to_string(),
                    target,
                    show_safe_zones: false,
                    snapshot_id: Some(snap.snapshot_id.clone()),
                },
            )
            .await
            .expect("render_frame must ignore poisoned JPEG and re-render genuine PNG");
        assert_eq!((res.width, res.height), (64, 48));
        let disk_after_jpeg = fs::read(&cached_path).expect("read overwritten png");
        assert!(
            disk_after_jpeg.starts_with(PNG_SIGNATURE),
            "overwritten cache file must have PNG signature"
        );
        let decoded = decode_png_bytes(&disk_after_jpeg).expect("decode overwritten png");
        assert_eq!((decoded.width, decoded.height), (64, 48));

        // 2. Overwrite the cache path with a valid 1x1 PNG (mismatched dimensions) — `render_frame`
        //    must reject the dimension mismatch, re-render, and overwrite with a 64x48 PNG.
        let wrong_dim_png = encode_png_bytes(&one_by_one).expect("encode 1x1 png");
        assert!(wrong_dim_png.starts_with(PNG_SIGNATURE));
        fs::write(&cached_path, &wrong_dim_png).expect("write mismatched-dimension png");

        let res2 = host
            .render_frame(
                &canonical_dir,
                RenderFrameRequest {
                    deliverable_id: "deliv-card".to_string(),
                    target,
                    show_safe_zones: false,
                    snapshot_id: Some(snap.snapshot_id),
                },
            )
            .await
            .expect("render_frame must ignore mismatched-dimension PNG and re-render");
        assert_eq!((res2.width, res2.height), (64, 48));
        let disk_after_mismatch = fs::read(&cached_path).expect("read overwritten png");
        assert!(disk_after_mismatch.starts_with(PNG_SIGNATURE));
        let decoded2 = decode_png_bytes(&disk_after_mismatch).expect("decode overwritten png");
        assert_eq!((decoded2.width, decoded2.height), (64, 48));
    }

    /// Builds a valid, spec-compliant 8-bit grayscale all-zero PNG of arbitrary `(width, height)`
    /// using fixed-Huffman DEFLATE RLE in O(width*height / 258) time and ~20 KiB RAM so unit tests
    /// can exercise genuine 8192×8192 solid PNGs without allocating a 256 MiB RGBA buffer.
    fn build_valid_solid_zero_png(width: u32, height: u32) -> Vec<u8> {
        fn crc32(data: &[u8]) -> u32 {
            let mut crc = 0xFFFF_FFFFu32;
            for &b in data {
                crc ^= u32::from(b);
                for _ in 0..8 {
                    let mask = (crc & 1).wrapping_neg();
                    crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
                }
            }
            !crc
        }

        fn push_chunk(out: &mut Vec<u8>, tag: &[u8; 4], payload: &[u8]) {
            out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
            let crc_start = out.len();
            out.extend_from_slice(tag);
            out.extend_from_slice(payload);
            let crc = crc32(&out[crc_start..]);
            out.extend_from_slice(&crc.to_be_bytes());
        }

        struct BitWriter {
            buf: Vec<u8>,
            acc: u32,
            bits: u8,
        }
        impl BitWriter {
            fn new() -> Self {
                Self {
                    buf: Vec::new(),
                    acc: 0,
                    bits: 0,
                }
            }
            fn push_lsb(&mut self, value: u32, count: u8) {
                self.acc |= value << self.bits;
                self.bits += count;
                while self.bits >= 8 {
                    self.buf.push((self.acc & 0xFF) as u8);
                    self.acc >>= 8;
                    self.bits -= 8;
                }
            }
            fn push_msb(&mut self, value: u32, count: u8) {
                for i in (0..count).rev() {
                    self.push_lsb((value >> i) & 1, 1);
                }
            }
            fn finish(mut self) -> Vec<u8> {
                if self.bits > 0 {
                    self.buf.push((self.acc & 0xFF) as u8);
                }
                self.buf
            }
        }

        // Raw PNG image stream for 1-bit grayscale (color type 0, bit_depth 1): each row has 1
        // filter byte (0) followed by `ceil(width / 8)` zero pixel bytes (~53 KiB for 8192×8192).
        let row_bytes = 1 + u64::from(width.div_ceil(8));
        let total_raw: u64 = row_bytes * u64::from(height);
        let mut zlib = Vec::new();
        zlib.extend_from_slice(&[0x78, 0x01]); // zlib header: deflate, 32K window, FCHECK valid

        let mut bw = BitWriter::new();
        bw.push_lsb(1, 1); // BFINAL = 1
        bw.push_lsb(1, 2); // BTYPE = 01 (fixed Huffman)

        // Emit one literal 0 (fixed Huffman code 0b0011_0000, 8 bits MSB), then repeat length-258
        // distance-1 matches (symbol 285 = 0b1100_0101 [8 bits MSB], dist 0 = 0b00000 [5 bits MSB]).
        bw.push_msb(0b0011_0000, 8);
        let mut remaining = total_raw - 1;
        while remaining >= 258 {
            bw.push_msb(0b1100_0101, 8);
            bw.push_msb(0, 5);
            remaining -= 258;
        }
        for _ in 0..remaining {
            bw.push_msb(0b0011_0000, 8);
        }
        bw.push_msb(0, 7); // end-of-block symbol 256
        zlib.extend_from_slice(&bw.finish());

        // Adler-32 of `total_raw` zero bytes: s1 = 1, s2 = (total_raw % 65521) as u32 (mod 65521).
        let s1: u32 = 1;
        let s2: u32 = (total_raw % 65_521) as u32;
        let adler32: u32 = (s2 << 16) | s1;
        zlib.extend_from_slice(&adler32.to_be_bytes());

        let mut png = Vec::new();
        png.extend_from_slice(PNG_SIGNATURE);
        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.extend_from_slice(&[1, 0, 0, 0, 0]); // bit_depth=1, color_type=0 (grayscale)
        push_chunk(&mut png, PNG_IHDR_TAG, &ihdr);
        push_chunk(&mut png, b"IDAT", &zlib);
        push_chunk(&mut png, b"IEND", &[]);
        png
    }

    #[tokio::test]
    async fn render_frame_rejects_8192x8192_cached_png_via_ihdr_before_decode_and_rerenders() {
        use zonda_doc::{
            ColorRgba, Composition, Deliverable, ExportFormat, Page, Project, save_project_dir,
        };
        use zonda_engine::ProjectEngine;

        // Sanity-check that our helper produces a genuinely decodable PNG on a small image.
        let tiny_valid = build_valid_solid_zero_png(4, 4);
        let tiny_decoded = decode_png_bytes(&tiny_valid).expect("4x4 helper PNG must decode");
        assert_eq!((tiny_decoded.width, tiny_decoded.height), (4, 4));

        // Build a genuine 8192×8192 solid PNG (~20 KiB compressed, 256 MiB if decompressed to RGBA).
        let bomb_png = build_valid_solid_zero_png(8_192, 8_192);
        assert!(
            bomb_png.len() < 128 * 1024,
            "8192x8192 solid PNG should compress well under 128 KiB (got {} bytes)",
            bomb_png.len()
        );
        assert_eq!(parse_png_ihdr_dimensions(&bomb_png), Some((8_192, 8_192)));

        let tmp = tempfile::TempDir::new().expect("tempdir");
        let cfg_dir = tmp.path().join("cfg");
        let proj_dir = tmp.path().join("proj");
        fs::create_dir_all(&cfg_dir).expect("create cfg");
        fs::create_dir_all(&proj_dir).expect("create proj");

        let mut project = Project::new("IHDR Guard", "2026-12-20T00:00:00Z").expect("project");
        project.compositions.insert(
            "comp-small".to_string(),
            Composition {
                id: "comp-small".to_string(),
                name: "Small".to_string(),
                body: CompositionKind::Static {
                    pages: vec![Page {
                        id: "page-1".to_string(),
                        name: "Slide 1".to_string(),
                        width: 64,
                        height: 48,
                        background: ColorRgba::from_u8(20, 40, 80, 255),
                        layers: Vec::new(),
                    }],
                },
            },
        );
        project.deliverables.insert(
            "deliv-small".to_string(),
            Deliverable {
                id: "deliv-small".to_string(),
                name: "Small PNG".to_string(),
                composition_id: "comp-small".to_string(),
                format: ExportFormat::Png,
                width: 64,
                height: 48,
                copy_docs: Vec::new(),
            },
        );
        save_project_dir(&proj_dir, &project).expect("save project");

        let canonical_dir = fs::canonicalize(&proj_dir).expect("canonical project");
        let mut engine = ProjectEngine::open(&canonical_dir).expect("open engine");
        let snap = engine
            .create_auto_snapshot(Some("ihdr-snap"), "2026-12-20T00:00:01Z".to_string())
            .expect("create snapshot");
        drop(engine);

        let target = RenderFrameTarget::Page { page_index: 0 };
        let file_name = build_snapshot_qa_png_filename(
            &snap.snapshot_id,
            &snap.payload_sha256,
            "deliv-small",
            target,
            false,
            &ProjectFonts::default(),
        );
        let qa_dir = canonical_dir
            .join(INTERNALS_DIR_NAME)
            .join(CACHE_DIR_NAME)
            .join(QA_CACHE_DIR_NAME);
        fs::create_dir_all(&qa_dir).expect("create qa dir");
        let cached_path = qa_dir.join(&file_name);
        fs::write(&cached_path, &bomb_png).expect("write 8192x8192 png");

        // Pre-decode IHDR check must reject immediately without decoding 256 MiB RGBA, even if
        // expected dimensions also claim 8192×8192 (exceeding `MAX_CACHED_SNAPSHOT_PIXELS`).
        assert!(
            load_validated_cached_png(&cached_path, 64, 48).is_none(),
            "load_validated_cached_png must reject 8192x8192 PNG via IHDR before decoding"
        );
        assert!(
            load_validated_cached_png(&cached_path, 8_192, 8_192).is_none(),
            "load_validated_cached_png must enforce MAX_CACHED_SNAPSHOT_PIXELS before decoding"
        );

        let host = DaemonAgentHost::new(AppState::new_for_test(cfg_dir, tmp.path().to_path_buf()));
        let res = host
            .render_frame(
                &canonical_dir,
                RenderFrameRequest {
                    deliverable_id: "deliv-small".to_string(),
                    target,
                    show_safe_zones: false,
                    snapshot_id: Some(snap.snapshot_id),
                },
            )
            .await
            .expect("render_frame must reject 8192x8192 cached PNG and re-render cleanly");
        assert_eq!((res.width, res.height), (64, 48));
        let disk_after = fs::read(&cached_path).expect("read re-rendered png");
        assert_eq!(parse_png_ihdr_dimensions(&disk_after), Some((64, 48)));
        let decoded = decode_png_bytes(&disk_after).expect("decode re-rendered png");
        assert_eq!((decoded.width, decoded.height), (64, 48));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn render_frame_ignores_and_atomically_replaces_intra_cache_symlink() {
        use std::os::unix::fs::symlink;
        use zonda_doc::{
            ColorRgba, Composition, Deliverable, ExportFormat, Page, Project, save_project_dir,
        };
        use zonda_engine::ProjectEngine;
        use zonda_render::RgbaImageBuffer;

        let tmp = tempfile::TempDir::new().expect("tempdir");
        let cfg_dir = tmp.path().join("cfg");
        let proj_dir = tmp.path().join("proj");
        fs::create_dir_all(&cfg_dir).expect("create cfg");
        fs::create_dir_all(&proj_dir).expect("create proj");

        let mut project = Project::new("Symlink Guard", "2026-12-20T00:00:00Z").expect("project");
        project.compositions.insert(
            "comp-sym".to_string(),
            Composition {
                id: "comp-sym".to_string(),
                name: "Sym".to_string(),
                body: CompositionKind::Static {
                    pages: vec![Page {
                        id: "page-1".to_string(),
                        name: "Slide 1".to_string(),
                        width: 32,
                        height: 24,
                        background: ColorRgba::from_u8(20, 40, 80, 255),
                        layers: Vec::new(),
                    }],
                },
            },
        );
        project.deliverables.insert(
            "deliv-sym".to_string(),
            Deliverable {
                id: "deliv-sym".to_string(),
                name: "Sym PNG".to_string(),
                composition_id: "comp-sym".to_string(),
                format: ExportFormat::Png,
                width: 32,
                height: 24,
                copy_docs: Vec::new(),
            },
        );
        save_project_dir(&proj_dir, &project).expect("save project");

        let canonical_dir = fs::canonicalize(&proj_dir).expect("canonical project");
        let mut engine = ProjectEngine::open(&canonical_dir).expect("open engine");
        let snap = engine
            .create_auto_snapshot(Some("sym-snap"), "2026-12-20T00:00:01Z".to_string())
            .expect("create snapshot");
        drop(engine);

        let target = RenderFrameTarget::Page { page_index: 0 };
        let file_name = build_snapshot_qa_png_filename(
            &snap.snapshot_id,
            &snap.payload_sha256,
            "deliv-sym",
            target,
            false,
            &ProjectFonts::default(),
        );
        let qa_dir = canonical_dir
            .join(INTERNALS_DIR_NAME)
            .join(CACHE_DIR_NAME)
            .join(QA_CACHE_DIR_NAME);
        fs::create_dir_all(&qa_dir).expect("create qa dir");

        // Place a valid red 32×24 sibling PNG inside `.zonda/cache/qa/` and point the snapshot's
        // cache path to it via an intra-cache symlink.
        let red_pixels = [255u8, 0, 0, 255].repeat(32 * 24);
        let red_png = encode_png_bytes(
            &RgbaImageBuffer::new(32, 24, red_pixels).expect("red rgba"),
        )
        .expect("encode red png");
        let sibling_path = qa_dir.join("sibling-target.png");
        fs::write(&sibling_path, &red_png).expect("write sibling png");

        let cached_path = qa_dir.join(&file_name);
        symlink(&sibling_path, &cached_path).expect("create intra-cache symlink");
        assert!(
            fs::symlink_metadata(&cached_path)
                .expect("symlink meta")
                .file_type()
                .is_symlink()
        );
        assert!(
            load_validated_cached_png(&cached_path, 32, 24).is_none(),
            "load_validated_cached_png must reject symlinks"
        );

        let host = DaemonAgentHost::new(AppState::new_for_test(cfg_dir, tmp.path().to_path_buf()));
        let res = host
            .render_frame(
                &canonical_dir,
                RenderFrameRequest {
                    deliverable_id: "deliv-sym".to_string(),
                    target,
                    show_safe_zones: false,
                    snapshot_id: Some(snap.snapshot_id),
                },
            )
            .await
            .expect("render_frame must treat intra-cache symlink as miss and replace atomically");
        assert_eq!((res.width, res.height), (32, 24));

        // Cache path is now a real non-symlink file with the blue snapshot pixels.
        let new_meta = fs::symlink_metadata(&cached_path).expect("replaced file meta");
        assert!(!new_meta.file_type().is_symlink() && new_meta.file_type().is_file());
        let replaced_decoded =
            decode_png_bytes(&fs::read(&cached_path).expect("read replaced")).expect("decode");
        assert_eq!(
            &replaced_decoded.pixels[0..4],
            &[20, 40, 80, 255],
            "replaced cache file must hold the real rendered snapshot, not the symlinked red sibling"
        );

        // Symlink target must remain completely untouched (atomic temp+rename replaced the link).
        let sibling_after =
            decode_png_bytes(&fs::read(&sibling_path).expect("read sibling")).expect("decode");
        assert_eq!(
            &sibling_after.pixels[0..4],
            &[255, 0, 0, 255],
            "atomic replacement of intra-cache symlink must never clobber the symlink target"
        );
    }

    #[test]
    fn compute_target_layout_diagnostics_rejects_line_amplification_and_preserves_render_error() {
        use zonda_doc::{
            CaptionAnimationMode, ColorRgba, EvaluatedCaptionLayer, EvaluatedLayer,
            EvaluatedTextLayer, Project, TextAlignment, TextStyle, Transform2D,
        };

        let project = Project::new("Diag Bounds", "2026-01-01T00:00:00Z").expect("project");

        let make_caption_frame = |full_text: String, max_width: Option<f32>| {
            EvaluatedRenderTarget::TimedFrame(EvaluatedFrame {
                time: Ticks::new(50),
                composition_id: "comp-1".to_string(),
                page_id: None,
                canvas_width: 1080,
                canvas_height: 1920,
                output_width: 1080,
                output_height: 1920,
                background: ColorRgba::from_u8(0, 0, 0, 255),
                layers: vec![EvaluatedLayer::Caption(EvaluatedCaptionLayer {
                    track_id: "track-cap".to_string(),
                    active_clip_id: Some("clip-cap".to_string()),
                    active_word_index: None,
                    full_text,
                    language: "en".to_string(),
                    mode: CaptionAnimationMode::Pop,
                    font_family: "Liberation Sans".to_string(),
                    font_size: 32.0,
                    alignment: TextAlignment::Center,
                    max_width,
                    base_color: ColorRgba::from_u8(255, 255, 255, 255),
                    active_color: ColorRgba::from_u8(255, 220, 0, 255),
                    spoken_color: ColorRgba::from_u8(255, 240, 120, 255),
                    background_pill: None,
                    outline: None,
                    shadow: None,
                    words: Vec::new(),
                    transform: Transform2D {
                        x: 540.0,
                        y: 960.0,
                        scale_x: 1.0,
                        scale_y: 1.0,
                        rotation_deg: 0.0,
                    },
                    opacity: 1.0,
                })],
            })
        };

        let make_text_scene = |text: String| {
            EvaluatedRenderTarget::StaticScene(EvaluatedScene {
                time_ticks: 0,
                composition_id: "comp-1".to_string(),
                page_id: "page-1".to_string(),
                canvas_width: 1080,
                canvas_height: 1080,
                output_width: 1080,
                output_height: 1080,
                background: ColorRgba::from_u8(0, 0, 0, 255),
                layers: vec![EvaluatedLayer::Text(EvaluatedTextLayer {
                    layer_id: "txt-1".to_string(),
                    text,
                    language: "en".to_string(),
                    style: TextStyle {
                        font_family: "Liberation Sans".to_string(),
                        font_size: 32.0,
                        font_weight: 400,
                        color: ColorRgba::from_u8(255, 255, 255, 255),
                        alignment: TextAlignment::Left,
                        max_width: Some(400.0),
                    },
                    transform: Transform2D {
                        x: 540.0,
                        y: 540.0,
                        scale_x: 1.0,
                        scale_y: 1.0,
                        rotation_deg: 0.0,
                    },
                    opacity: 1.0,
                })],
            })
        };

        // 1. Pre-shaping explicit line-break amplification payloads on the MCP caption path must
        //    all be rejected cleanly before Parley shaping.
        for (label, payload) in [
            ("lf_32768", "a\n".repeat(32_768)),
            ("cr_3000", "a\r".repeat(3_000)),
            ("ls_3000", "a\u{2028}".repeat(3_000)),
            ("ps_3000", "a\u{2029}".repeat(3_000)),
        ] {
            let err = compute_target_layout_diagnostics(
                &project,
                "comp-1",
                &make_caption_frame(payload.clone(), Some(400.0)),
                &ProjectFonts::default(),
            )
            .expect_err("MCP caption path must reject line-break amplification");
            match err {
                AcpError::HostRejected { reason } => {
                    assert!(
                        reason.contains("MAX_TEXT_LINES") || reason.contains("2048"),
                        "caption `{label}` rejection should mention line limit, got: {reason}"
                    );
                }
                other => panic!("expected AcpError::HostRejected for `{label}`, got {other:?}"),
            }

            // 2. Text layer path must also reject pre-shaping AND preserve the concrete
            //    `RenderError` reason (`2048` lines) into `AcpError::HostRejected { reason }`.
            let txt_err = compute_target_layout_diagnostics(
                &project,
                "comp-1",
                &make_text_scene(payload),
                &ProjectFonts::default(),
            )
            .expect_err("MCP text path must reject line-break amplification");
            match txt_err {
                AcpError::HostRejected { reason } => {
                    assert!(
                        reason.contains("Parley text layout measurement failed")
                            && reason.contains("2048"),
                        "text `{label}` rejection must preserve concrete RenderError reason, got: {reason}"
                    );
                }
                other => {
                    panic!("expected AcpError::HostRejected for text `{label}`, got {other:?}")
                }
            }
        }

        // 3. Wrapped caption exceeding 2_048 lines inside Parley preserves the concrete
        //    `RenderError::TextLayoutExceededLimits` reason through `caption_measure_err`.
        let wrapped_caption_err = compute_target_layout_diagnostics(
            &project,
            "comp-1",
            &make_caption_frame("a ".repeat(2_200), Some(1.0)),
            &ProjectFonts::default(),
        )
        .expect_err("wrapped caption > 2048 lines must fail");
        match wrapped_caption_err {
            AcpError::HostRejected { reason } => {
                assert!(
                    reason.contains("Parley caption layout measurement failed")
                        && reason.contains("2048"),
                    "wrapped caption rejection must preserve concrete RenderError reason, got: {reason}"
                );
            }
            other => panic!("expected AcpError::HostRejected for wrapped caption, got {other:?}"),
        }
    }
}
