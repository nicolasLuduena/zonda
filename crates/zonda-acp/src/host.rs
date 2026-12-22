use std::collections::BTreeMap;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
pub use zonda_proto::{
    AudioSynthRequest, AudioSynthResult, ImageGenPlacement, ImageGenRequest, ImageGenResult,
    MatteApplyMode, MatteForegroundHint, MatteSegmentRequest, MatteSegmentResult, VideoGenRequest,
    VideoGenResult,
};
use zonda_proto::{DocumentDiff, InpaintEditRequest, LayoutDiagnostic, SnapshotId, Transaction};

use crate::error::AcpError;
use crate::external_mcp::{
    is_shell_interpreter, validate_https_url, validate_loopback_http_url_str,
    validate_stdio_command_no_traversal,
};
use crate::profile::{McpServerConfig, McpTransport};

/// Object-safe boxed future returned by [`AgentHost`] methods (zero external async-trait crate).
pub type HostFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, AcpError>> + Send + 'a>>;

/// Default fail-closed result for optional [`AgentHost`] capabilities not implemented by a host.
fn capability_not_implemented<'a, T: 'a>() -> HostFuture<'a, T> {
    Box::pin(async {
        Err(AcpError::HostRejected {
            reason: "capability not implemented by this AgentHost".to_string(),
        })
    })
}

/// Canonical MCP server name passed inside ACP `session/new` (`mcpServers`).
pub const ZONDA_MCP_SERVER_NAME: &str = "zonda";

/// Canonical MCP tool name for inspecting full Project state.
pub const MCP_TOOL_INSPECT_PROJECT: &str = "inspect_project";
/// Canonical MCP tool name for inspecting a specific Deliverable and its Composition.
pub const MCP_TOOL_INSPECT_DELIVERABLE: &str = "inspect_deliverable";
/// Canonical MCP tool name for inspecting attached Markdown Copy Docs (`docs/*.md`).
pub const MCP_TOOL_INSPECT_COPY_DOCS: &str = "inspect_copy_docs";
/// Canonical MCP tool name for inspecting media transcripts under `assets/`.
pub const MCP_TOOL_INSPECT_TRANSCRIPT: &str = "inspect_transcript";
/// Canonical MCP tool name for dispatching an atomic `zonda-proto` Transaction.
pub const MCP_TOOL_DISPATCH_TRANSACTION: &str = "dispatch_transaction";
/// Canonical MCP tool name for executing safe, project-scoped media inspection/tool actions.
pub const MCP_TOOL_RUN_MEDIA_TOOL: &str = "run_media_tool";
/// Canonical MCP tool name for reloading declarative plugins and Platform Presets.
pub const MCP_TOOL_RELOAD_PLUGINS: &str = "reload_plugins";
/// Canonical MCP tool name for rendering a Deliverable Page or exact `zonda-time` frame to PNG for visual QA.
pub const MCP_TOOL_RENDER_FRAME: &str = "render_frame";
/// Canonical MCP tool name for describing `zonda-proto` command JSON Schemas.
pub const MCP_TOOL_DESCRIBE_COMMANDS: &str = "describe_commands";
/// Canonical MCP tool name for listing loaded declarative plugins, presets, shaders, media tools, and skills.
pub const MCP_TOOL_LIST_PLUGINS: &str = "list_plugins";
/// Canonical MCP tool name for applying a declarative Brand Kit to the active Project.
pub const MCP_TOOL_APPLY_BRAND_KIT: &str = "apply_brand_kit";
/// Canonical MCP tool name for applying a Platform Preset to a Composition.
pub const MCP_TOOL_APPLY_PLATFORM_PRESET: &str = "apply_platform_preset";
/// Canonical MCP tool name for applying a caption style preset to caption clips.
pub const MCP_TOOL_APPLY_CAPTION_STYLE: &str = "apply_caption_style";
/// Canonical MCP tool name for applying a declarative WGSL shader filter to a target.
pub const MCP_TOOL_APPLY_SHADER_FILTER: &str = "apply_shader_filter";
/// Canonical MCP tool name for applying a declarative shader transition between two clips.
pub const MCP_TOOL_APPLY_CLIP_TRANSITION: &str = "apply_clip_transition";
/// Canonical MCP tool name for instantiating a Copy Template as a Copy Doc.
pub const MCP_TOOL_INSTANTIATE_COPY_TEMPLATE: &str = "instantiate_copy_template";
/// Canonical MCP tool name for evaluating Copy Guide checks against a Copy Doc or content.
pub const MCP_TOOL_EVALUATE_COPY_GUIDE: &str = "evaluate_copy_guide";
/// Canonical MCP tool name for transcribing media audio via a configured media tool.
pub const MCP_TOOL_TRANSCRIBE_MEDIA: &str = "transcribe_media";
/// Canonical MCP tool name for non-destructively importing media into Smart Media.
pub const MCP_TOOL_IMPORT_MEDIA: &str = "import_media";
/// Canonical MCP tool name for reporting Smart Media status for the Project.
pub const MCP_TOOL_MEDIA_STATUS: &str = "media_status";
/// Canonical MCP tool name for relinking a Smart Media record to a new source path.
pub const MCP_TOOL_RELINK_MEDIA: &str = "relink_media";
/// Canonical MCP tool name for consolidating path-referenced media into `<project>/assets/`.
pub const MCP_TOOL_CONSOLIDATE_MEDIA: &str = "consolidate_media";
/// Canonical MCP tool name for starting an asynchronous Export Job.
pub const MCP_TOOL_EXPORT_START: &str = "export_start";
/// Canonical MCP tool name for inspecting one or all tracked Export Jobs.
pub const MCP_TOOL_EXPORT_STATUS: &str = "export_status";
/// Canonical MCP tool name for cancelling a tracked Export Job.
pub const MCP_TOOL_EXPORT_CANCEL: &str = "export_cancel";
/// Canonical MCP tool name for undoing the last Project revision.
pub const MCP_TOOL_UNDO: &str = "undo";
/// Canonical MCP tool name for redoing the last undone Project revision.
pub const MCP_TOOL_REDO: &str = "redo";
/// Canonical MCP tool name for listing Time Travel Snapshots for the Project.
pub const MCP_TOOL_LIST_SNAPSHOTS: &str = "list_snapshots";
/// Canonical MCP tool name for creating a named Time Travel Snapshot.
pub const MCP_TOOL_CREATE_SNAPSHOT: &str = "create_snapshot";
/// Canonical MCP tool name for restoring a Time Travel Snapshot by ID.
pub const MCP_TOOL_RESTORE_SNAPSHOT: &str = "restore_snapshot";
/// Canonical MCP tool name for authoring or updating a project-local Brand Kit manifest.
pub const MCP_TOOL_CREATE_BRAND_KIT: &str = "create_brand_kit";
/// Canonical MCP tool name for listing recent Zonda Projects from the Project registry.
pub const MCP_TOOL_LIST_PROJECTS: &str = "list_projects";
/// Canonical MCP tool name for creating a new Zonda Project inside the daemon's default Projects root.
pub const MCP_TOOL_CREATE_PROJECT: &str = "create_project";
/// Canonical MCP tool name for opening an existing Zonda Project directory and recording it in the registry.
pub const MCP_TOOL_OPEN_PROJECT: &str = "open_project";
/// Canonical MCP tool name for opening a Zonda Project and requesting the UI to switch to it.
pub const MCP_TOOL_SWITCH_PROJECT: &str = "switch_project";
/// Canonical MCP tool name for non-destructively trashing an idle registered Zonda Project.
pub const MCP_TOOL_DELETE_PROJECT: &str = "delete_project";
/// Canonical MCP tool name for inspecting one or all tracked asynchronous Media Jobs.
pub const MCP_TOOL_MEDIA_JOB_STATUS: &str = "media_job_status";
/// Canonical MCP tool name for cancelling a tracked asynchronous Media Job.
pub const MCP_TOOL_MEDIA_JOB_CANCEL: &str = "media_job_cancel";
/// Canonical MCP tool name for generating a raster image via an installed `image_gen` Media Tool.
pub const MCP_TOOL_GENERATE_IMAGE: &str = "generate_image";
/// Canonical MCP tool name for non-destructive AI background removal / RGBA PNG cutout.
pub const MCP_TOOL_MATTE_SEGMENT: &str = "matte_segment";
/// Canonical MCP tool name for synthesizing voiceover audio from text or a Copy Doc.
pub const MCP_TOOL_AUDIO_SYNTH: &str = "audio_synth";
/// Canonical MCP tool name for starting an asynchronous AI video generation (`video_gen`) job.
pub const MCP_TOOL_VIDEO_GEN: &str = "video_gen";
/// Canonical MCP tool name for non-destructive masked image Erase or Generative Fill (`inpaint_edit`).
pub const MCP_TOOL_INPAINT_EDIT: &str = "inpaint_edit";
/// Canonical MCP tool name for render-free layout and text-overflow diagnostics inspection.
pub const MCP_TOOL_INSPECT_LAYOUT_DIAGNOSTICS: &str = "inspect_layout_diagnostics";

/// Ordered list of all canonical Zonda MCP tool names.
pub const ZONDA_MCP_TOOL_NAMES: [&str; 44] = [
    MCP_TOOL_INSPECT_PROJECT,
    MCP_TOOL_INSPECT_DELIVERABLE,
    MCP_TOOL_INSPECT_COPY_DOCS,
    MCP_TOOL_INSPECT_TRANSCRIPT,
    MCP_TOOL_DISPATCH_TRANSACTION,
    MCP_TOOL_RUN_MEDIA_TOOL,
    MCP_TOOL_RELOAD_PLUGINS,
    MCP_TOOL_RENDER_FRAME,
    MCP_TOOL_DESCRIBE_COMMANDS,
    MCP_TOOL_LIST_PLUGINS,
    MCP_TOOL_APPLY_BRAND_KIT,
    MCP_TOOL_APPLY_PLATFORM_PRESET,
    MCP_TOOL_APPLY_CAPTION_STYLE,
    MCP_TOOL_APPLY_SHADER_FILTER,
    MCP_TOOL_APPLY_CLIP_TRANSITION,
    MCP_TOOL_INSTANTIATE_COPY_TEMPLATE,
    MCP_TOOL_EVALUATE_COPY_GUIDE,
    MCP_TOOL_TRANSCRIBE_MEDIA,
    MCP_TOOL_IMPORT_MEDIA,
    MCP_TOOL_MEDIA_STATUS,
    MCP_TOOL_RELINK_MEDIA,
    MCP_TOOL_CONSOLIDATE_MEDIA,
    MCP_TOOL_EXPORT_START,
    MCP_TOOL_EXPORT_STATUS,
    MCP_TOOL_EXPORT_CANCEL,
    MCP_TOOL_UNDO,
    MCP_TOOL_REDO,
    MCP_TOOL_LIST_SNAPSHOTS,
    MCP_TOOL_CREATE_SNAPSHOT,
    MCP_TOOL_RESTORE_SNAPSHOT,
    MCP_TOOL_CREATE_BRAND_KIT,
    MCP_TOOL_LIST_PROJECTS,
    MCP_TOOL_CREATE_PROJECT,
    MCP_TOOL_OPEN_PROJECT,
    MCP_TOOL_SWITCH_PROJECT,
    MCP_TOOL_DELETE_PROJECT,
    MCP_TOOL_MEDIA_JOB_STATUS,
    MCP_TOOL_MEDIA_JOB_CANCEL,
    MCP_TOOL_GENERATE_IMAGE,
    MCP_TOOL_MATTE_SEGMENT,
    MCP_TOOL_AUDIO_SYNTH,
    MCP_TOOL_VIDEO_GEN,
    MCP_TOOL_INPAINT_EDIT,
    MCP_TOOL_INSPECT_LAYOUT_DIAGNOSTICS,
];

/// Standard MCP tool descriptor returned by `tools/list`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpToolDescriptor {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

/// Optional AI-turn correlation context passed to [`AgentHost::dispatch_transaction`] so `zondad`
/// captures automatic pre-turn and post-turn `.zonda/history.db` Time Travel Snapshots.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TurnSnapshotContext {
    pub thread_id: String,
    pub turn_id: String,
}

/// Target frame selector for [`AgentHost::render_frame`]: either a static Page index (`t = 0`)
/// or an exact timed `zonda-time` tick (`705_600_000` ticks/sec).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", deny_unknown_fields)]
pub enum RenderFrameTarget {
    /// 0-based page index inside a static Composition (`t = 0`).
    Page { page_index: usize },
    /// Exact `zonda-time` integer tick inside a timed Composition (`0 <= ticks < duration`).
    Tick { ticks: i64 },
}

/// Renderer-agnostic request payload for [`AgentHost::render_frame`] (ADR-0001).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RenderFrameRequest {
    pub deliverable_id: String,
    pub target: RenderFrameTarget,
    #[serde(default)]
    pub show_safe_zones: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_id: Option<SnapshotId>,
}

/// Structured result returned by [`AgentHost::render_frame`] with canonical `.zonda/cache/qa/`
/// path metadata, optional inline base64 PNG payload for MCP image responses, and automatic
/// structured layout diagnostics.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RenderFrameResult {
    pub project_dir: String,
    pub deliverable_id: String,
    pub composition_id: String,
    pub target: RenderFrameTarget,
    pub show_safe_zones: bool,
    pub width: u32,
    pub height: u32,
    /// Project-relative path strictly under `.zonda/cache/qa/`.
    pub relative_path: String,
    /// Canonical absolute path strictly inside `<project>/.zonda/cache/qa/`.
    pub output_path: String,
    pub mime_type: String,
    pub png_bytes: usize,
    pub sha256: String,
    /// Standard RFC 4648 base64-encoded PNG bytes for MCP `image` content blocks when within bounds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub png_base64: Option<String>,
    /// Deterministic layout diagnostics computed automatically for the rendered Deliverable target.
    #[serde(default)]
    pub diagnostics: Vec<LayoutDiagnostic>,
}

/// Request payload for render-free [`AgentHost::inspect_layout_diagnostics`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InspectLayoutDiagnosticsRequest {
    pub deliverable_id: String,
    pub target: RenderFrameTarget,
}

/// Structured result returned by render-free [`AgentHost::inspect_layout_diagnostics`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InspectLayoutDiagnosticsResult {
    pub project_dir: String,
    pub deliverable_id: String,
    pub composition_id: String,
    pub target: RenderFrameTarget,
    pub width: u32,
    pub height: u32,
    pub diagnostics: Vec<LayoutDiagnostic>,
    pub truncated: bool,
    pub total_count: usize,
}

/// Request payload for [`AgentHost::describe_commands`] (optional command name/category filter).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DescribeCommandsRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<String>,
}

/// Request payload for [`AgentHost::list_plugins`] (optional plugin category filter).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListPluginsRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

/// Request payload for [`AgentHost::apply_brand_kit`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApplyBrandKitHostRequest {
    pub brand_kit_id: String,
}

/// Request payload for [`AgentHost::apply_platform_preset`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApplyPlatformPresetHostRequest {
    pub composition_id: String,
    pub preset_id: String,
}

/// Request payload for [`AgentHost::apply_caption_style`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApplyCaptionStyleHostRequest {
    pub composition_id: String,
    pub track_id: String,
    pub preset_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clip_ids: Option<Vec<String>>,
}

/// Request payload for [`AgentHost::apply_shader_filter`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApplyShaderFilterHostRequest {
    pub shader_id: String,
    pub target: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding_id: Option<String>,
    #[serde(default)]
    pub params: Value,
}

/// Request payload for [`AgentHost::apply_clip_transition`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApplyClipTransitionHostRequest {
    pub shader_id: String,
    pub composition_id: String,
    pub from_track_id: String,
    pub from_clip_id: String,
    pub to_track_id: String,
    pub to_clip_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transition_id: Option<String>,
    #[serde(default)]
    pub params: Value,
}

/// Request payload for [`AgentHost::instantiate_copy_template`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstantiateCopyTemplateHostRequest {
    pub deliverable_id: String,
    pub template_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy_doc_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overwrite_existing: Option<bool>,
}

/// Request payload for [`AgentHost::evaluate_copy_guide`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvaluateCopyGuideHostRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deliverable_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy_doc_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy_doc_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform_id: Option<String>,
}

/// Request payload for [`AgentHost::transcribe_media`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscribeMediaHostRequest {
    pub composition_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_path: Option<String>,
    pub language: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_path: Option<String>,
}

/// Request payload for [`AgentHost::import_media`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportMediaHostRequest {
    pub source_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_id: Option<String>,
}

/// Request payload for [`AgentHost::relink_media`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelinkMediaHostRequest {
    pub media_id: String,
    pub new_source_path: String,
}

/// Request payload for [`AgentHost::consolidate_media`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConsolidateMediaHostRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_id: Option<String>,
}

/// Request payload for [`AgentHost::export_start`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportStartHostRequest {
    pub deliverable_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_name: Option<String>,
}

/// Request payload for [`AgentHost::create_snapshot`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateSnapshotHostRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// Request payload for [`AgentHost::restore_snapshot`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreSnapshotHostRequest {
    pub snapshot_id: String,
}

/// Request payload for [`AgentHost::create_brand_kit`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateBrandKitHostRequest {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub palette: Value,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub typography: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub font_sizes: BTreeMap<String, f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice_notes: Option<String>,
    #[serde(default)]
    pub overwrite: bool,
}

/// Request payload for [`AgentHost::create_project`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateProjectHostRequest {
    pub name: String,
}

/// Request payload for [`AgentHost::open_project`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenProjectHostRequest {
    pub project_dir: String,
}

/// Request payload for [`AgentHost::switch_project`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SwitchProjectHostRequest {
    pub project_dir: String,
}

/// Request payload for [`AgentHost::delete_project`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeleteProjectHostRequest {
    pub project_dir: String,
    pub confirm_title: String,
}

/// Host capability boundary defined in L5 `zonda-acp` and implemented by L5 `zondad` (ADR-0001 §3),
/// eliminating any `zondad <-> zonda-acp` dependency cycle while backing Zonda's token-gated MCP server.
pub trait AgentHost: Send + Sync {
    /// Inspects the canonical Project document (`zonda.json`), revision, and Copy Doc index.
    fn inspect_project<'a>(&'a self, project_dir: &'a Path) -> HostFuture<'a, Value>;

    /// Inspects a single Deliverable and its bound Composition metadata.
    fn inspect_deliverable<'a>(
        &'a self,
        project_dir: &'a Path,
        deliverable_id: &'a str,
    ) -> HostFuture<'a, Value>;

    /// Inspects attached Markdown Copy Docs strictly under `<project>/docs/`.
    fn inspect_copy_docs<'a>(
        &'a self,
        project_dir: &'a Path,
        path: Option<&'a str>,
    ) -> HostFuture<'a, Value>;

    /// Inspects transcript files under `<project>/assets/` (optionally filtered by `media_id` or `path`).
    fn inspect_transcript<'a>(
        &'a self,
        project_dir: &'a Path,
        media_id: Option<&'a str>,
        path: Option<&'a str>,
    ) -> HostFuture<'a, Value>;

    /// Validates and commits an atomic [`Transaction`], returning its [`DocumentDiff`].
    fn dispatch_transaction<'a>(
        &'a self,
        project_dir: &'a Path,
        transaction: Transaction,
        turn_context: Option<TurnSnapshotContext>,
    ) -> HostFuture<'a, DocumentDiff>;

    /// Runs a safe, deterministic, project-scoped media tool (never mutating source media).
    fn run_media_tool<'a>(
        &'a self,
        project_dir: &'a Path,
        tool_name: &'a str,
        args: Value,
    ) -> HostFuture<'a, Value>;

    /// Reloads built-in, global, and project-local declarative plugins and Platform Presets.
    fn reload_plugins<'a>(&'a self, project_dir: Option<&'a Path>) -> HostFuture<'a, Value>;

    /// Renders a static Page or exact timed `zonda-time` frame of a Deliverable to PNG strictly
    /// inside `<project>/.zonda/cache/qa/` via `zonda-render` / `zonda-media`.
    fn render_frame<'a>(
        &'a self,
        project_dir: &'a Path,
        request: RenderFrameRequest,
    ) -> HostFuture<'a, RenderFrameResult>;

    /// Describes available `zonda-proto` commands and their exact JSON Schemas/examples.
    fn describe_commands<'a>(&'a self, _request: DescribeCommandsRequest) -> HostFuture<'a, Value> {
        capability_not_implemented()
    }

    /// Lists loaded declarative plugins, shader specs, presets, media tools, and skills.
    fn list_plugins<'a>(
        &'a self,
        _project_dir: Option<&'a Path>,
        _request: ListPluginsRequest,
    ) -> HostFuture<'a, Value> {
        capability_not_implemented()
    }

    /// Applies a declarative Brand Kit to the active Project.
    fn apply_brand_kit<'a>(
        &'a self,
        _project_dir: &'a Path,
        _request: ApplyBrandKitHostRequest,
        _turn_context: Option<TurnSnapshotContext>,
    ) -> HostFuture<'a, Value> {
        capability_not_implemented()
    }

    /// Applies a declarative Platform Preset to a Composition.
    fn apply_platform_preset<'a>(
        &'a self,
        _project_dir: &'a Path,
        _request: ApplyPlatformPresetHostRequest,
        _turn_context: Option<TurnSnapshotContext>,
    ) -> HostFuture<'a, Value> {
        capability_not_implemented()
    }

    /// Applies a caption style preset to caption clips on a track.
    fn apply_caption_style<'a>(
        &'a self,
        _project_dir: &'a Path,
        _request: ApplyCaptionStyleHostRequest,
        _turn_context: Option<TurnSnapshotContext>,
    ) -> HostFuture<'a, Value> {
        capability_not_implemented()
    }

    /// Applies a declarative WGSL shader filter to a target binding.
    fn apply_shader_filter<'a>(
        &'a self,
        _project_dir: &'a Path,
        _request: ApplyShaderFilterHostRequest,
        _turn_context: Option<TurnSnapshotContext>,
    ) -> HostFuture<'a, Value> {
        capability_not_implemented()
    }

    /// Applies a declarative shader transition between two clips.
    fn apply_clip_transition<'a>(
        &'a self,
        _project_dir: &'a Path,
        _request: ApplyClipTransitionHostRequest,
        _turn_context: Option<TurnSnapshotContext>,
    ) -> HostFuture<'a, Value> {
        capability_not_implemented()
    }

    /// Instantiates a Copy Template into a Copy Doc for a Deliverable.
    fn instantiate_copy_template<'a>(
        &'a self,
        _project_dir: &'a Path,
        _request: InstantiateCopyTemplateHostRequest,
        _turn_context: Option<TurnSnapshotContext>,
    ) -> HostFuture<'a, Value> {
        capability_not_implemented()
    }

    /// Evaluates Copy Guide checks against a Copy Doc or inline content.
    fn evaluate_copy_guide<'a>(
        &'a self,
        _project_dir: Option<&'a Path>,
        _request: EvaluateCopyGuideHostRequest,
    ) -> HostFuture<'a, Value> {
        capability_not_implemented()
    }

    /// Transcribes media audio through a configured media tool.
    fn transcribe_media<'a>(
        &'a self,
        _project_dir: &'a Path,
        _request: TranscribeMediaHostRequest,
        _turn_context: Option<TurnSnapshotContext>,
    ) -> HostFuture<'a, Value> {
        capability_not_implemented()
    }

    /// Non-destructively imports media into Smart Media.
    fn import_media<'a>(
        &'a self,
        _project_dir: &'a Path,
        _request: ImportMediaHostRequest,
        _turn_context: Option<TurnSnapshotContext>,
    ) -> HostFuture<'a, Value> {
        capability_not_implemented()
    }

    /// Reports missing, broken, and path-referenced Smart Media records.
    fn media_status<'a>(&'a self, _project_dir: &'a Path) -> HostFuture<'a, Value> {
        capability_not_implemented()
    }

    /// Relinks a Smart Media record to a new source path.
    fn relink_media<'a>(
        &'a self,
        _project_dir: &'a Path,
        _request: RelinkMediaHostRequest,
        _turn_context: Option<TurnSnapshotContext>,
    ) -> HostFuture<'a, Value> {
        capability_not_implemented()
    }

    /// Consolidates path-referenced Smart Media into `<project>/assets/`.
    fn consolidate_media<'a>(
        &'a self,
        _project_dir: &'a Path,
        _request: ConsolidateMediaHostRequest,
        _turn_context: Option<TurnSnapshotContext>,
    ) -> HostFuture<'a, Value> {
        capability_not_implemented()
    }

    /// Starts a tracked asynchronous Export Job into `<project>/exports/`.
    fn export_start<'a>(
        &'a self,
        _project_dir: &'a Path,
        _request: ExportStartHostRequest,
    ) -> HostFuture<'a, Value> {
        capability_not_implemented()
    }

    /// Gets one Export Job or lists all tracked Export Jobs for the Project.
    fn export_status<'a>(
        &'a self,
        _project_dir: &'a Path,
        _job_id: Option<&'a str>,
    ) -> HostFuture<'a, Value> {
        capability_not_implemented()
    }

    /// Cancels a tracked Export Job.
    fn export_cancel<'a>(
        &'a self,
        _project_dir: &'a Path,
        _job_id: &'a str,
    ) -> HostFuture<'a, Value> {
        capability_not_implemented()
    }

    /// Undoes the last Project revision.
    fn undo<'a>(
        &'a self,
        _project_dir: &'a Path,
        _turn_context: Option<TurnSnapshotContext>,
    ) -> HostFuture<'a, Value> {
        capability_not_implemented()
    }

    /// Redoes the last undone Project revision.
    fn redo<'a>(
        &'a self,
        _project_dir: &'a Path,
        _turn_context: Option<TurnSnapshotContext>,
    ) -> HostFuture<'a, Value> {
        capability_not_implemented()
    }

    /// Lists Time Travel Snapshots for the Project.
    fn list_snapshots<'a>(&'a self, _project_dir: &'a Path) -> HostFuture<'a, Value> {
        capability_not_implemented()
    }

    /// Creates a named Time Travel Snapshot.
    fn create_snapshot<'a>(
        &'a self,
        _project_dir: &'a Path,
        _request: CreateSnapshotHostRequest,
    ) -> HostFuture<'a, Value> {
        capability_not_implemented()
    }

    /// Restores a Time Travel Snapshot by ID.
    fn restore_snapshot<'a>(
        &'a self,
        _project_dir: &'a Path,
        _request: RestoreSnapshotHostRequest,
        _turn_context: Option<TurnSnapshotContext>,
    ) -> HostFuture<'a, Value> {
        capability_not_implemented()
    }

    /// Authors or updates a project-local declarative Brand Kit manifest and reloads plugins.
    fn create_brand_kit<'a>(
        &'a self,
        _project_dir: &'a Path,
        _request: CreateBrandKitHostRequest,
    ) -> HostFuture<'a, Value> {
        capability_not_implemented()
    }

    /// Lists recent Zonda Projects from `ProjectRegistry` (metadata only).
    fn list_projects<'a>(&'a self) -> HostFuture<'a, Value> {
        capability_not_implemented()
    }

    /// Creates a new Zonda Project strictly inside the daemon's default Projects root.
    fn create_project<'a>(&'a self, _request: CreateProjectHostRequest) -> HostFuture<'a, Value> {
        capability_not_implemented()
    }

    /// Validates and opens an existing Zonda Project directory, recording it in `ProjectRegistry`.
    fn open_project<'a>(&'a self, _request: OpenProjectHostRequest) -> HostFuture<'a, Value> {
        capability_not_implemented()
    }

    /// Opens a registered or valid existing Zonda Project and broadcasts a UI switch request.
    fn switch_project<'a>(&'a self, _request: SwitchProjectHostRequest) -> HostFuture<'a, Value> {
        capability_not_implemented()
    }

    /// Non-destructively moves an idle registered Zonda Project into daemon-managed trash.
    fn delete_project<'a>(&'a self, _request: DeleteProjectHostRequest) -> HostFuture<'a, Value> {
        capability_not_implemented()
    }

    /// Gets one Media Job or lists all tracked Media Jobs for the Project.
    fn media_job_status<'a>(
        &'a self,
        _project_dir: &'a Path,
        _job_id: Option<&'a str>,
    ) -> HostFuture<'a, Value> {
        capability_not_implemented()
    }

    /// Cancels a tracked asynchronous Media Job.
    fn media_job_cancel<'a>(
        &'a self,
        _project_dir: &'a Path,
        _job_id: &'a str,
    ) -> HostFuture<'a, Value> {
        capability_not_implemented()
    }

    /// Generates a raster image through an installed `image_gen` Media Tool, imports it into
    /// `<project>/assets/` with provenance, and optionally places an undoable Image Layer on a Page.
    fn generate_image<'a>(
        &'a self,
        _project_dir: &'a Path,
        _request: ImageGenRequest,
        _turn_context: Option<TurnSnapshotContext>,
    ) -> HostFuture<'a, ImageGenResult> {
        capability_not_implemented()
    }

    /// Runs a configured `matte_segment` Media Tool to produce an RGBA PNG cutout non-destructively,
    /// importing it into `<project>/assets/` with provenance and optionally swapping or layering it.
    fn matte_segment<'a>(
        &'a self,
        _project_dir: &'a Path,
        _request: MatteSegmentRequest,
        _turn_context: Option<TurnSnapshotContext>,
    ) -> HostFuture<'a, MatteSegmentResult> {
        capability_not_implemented()
    }

    /// Synthesizes voiceover audio from inline text or a Copy Doc via a configured `audio_synth`
    /// Media Tool, probes exact duration in `zonda-time` ticks, imports it non-destructively into
    /// Smart Media with provenance, and optionally places an audio Clip on a timed Composition.
    fn audio_synth<'a>(
        &'a self,
        _project_dir: &'a Path,
        _request: AudioSynthRequest,
        _turn_context: Option<TurnSnapshotContext>,
    ) -> HostFuture<'a, AudioSynthResult> {
        capability_not_implemented()
    }

    /// Starts a tracked asynchronous AI video generation (`video_gen`) Media Job.
    fn video_gen<'a>(
        &'a self,
        _project_dir: &'a Path,
        _request: VideoGenRequest,
        _turn_context: Option<TurnSnapshotContext>,
    ) -> HostFuture<'a, Value> {
        capability_not_implemented()
    }

    /// Starts a non-destructive masked image Magic Erase or Generative Fill (`inpaint_edit`) Media Job.
    fn inpaint_edit<'a>(
        &'a self,
        _project_dir: &'a Path,
        _request: InpaintEditRequest,
        _turn_context: Option<TurnSnapshotContext>,
    ) -> HostFuture<'a, Value> {
        capability_not_implemented()
    }

    /// Computes deterministic, render-free layout diagnostics for a Deliverable Page or exact
    /// timed `zonda-time` tick without invoking GPU rendering.
    fn inspect_layout_diagnostics<'a>(
        &'a self,
        _project_dir: &'a Path,
        _request: InspectLayoutDiagnosticsRequest,
    ) -> HostFuture<'a, InspectLayoutDiagnosticsResult> {
        capability_not_implemented()
    }
}

/// Returns the canonical MCP `tools/list` descriptors for all 44 Zonda MCP tools.
pub fn zonda_mcp_tool_descriptors() -> Vec<McpToolDescriptor> {
    vec![
        McpToolDescriptor {
            name: MCP_TOOL_INSPECT_PROJECT.to_string(),
            description: "Inspect the Zonda Project document (zonda.json), monotonic revision, undo/redo availability, and Copy Doc index.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": {
                        "type": "string",
                        "description": "Canonical project directory path (optional when using a session-scoped MCP token)."
                    }
                },
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_INSPECT_DELIVERABLE.to_string(),
            description: "Inspect a specific Deliverable, its bound Composition, and referenced Smart Media records.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": { "type": "string" },
                    "deliverable_id": { "type": "string" }
                },
                "required": ["deliverable_id"],
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_INSPECT_COPY_DOCS.to_string(),
            description: "Read attached Markdown Copy Docs strictly under `<project>/docs/*.md`.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": { "type": "string" },
                    "path": {
                        "type": "string",
                        "description": "Optional project-relative Copy Doc path such as `docs/caption.md`."
                    }
                },
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_INSPECT_TRANSCRIPT.to_string(),
            description: "Read transcript files under `<project>/assets/` filtered by `media_id` or project-relative `path`.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": { "type": "string" },
                    "media_id": { "type": "string" },
                    "path": { "type": "string" }
                },
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_DISPATCH_TRANSACTION.to_string(),
            description: "Dispatch an atomic, validated zonda-proto Transaction editing Project settings, Deliverables, Compositions, static Pages/Layers, timed Tracks/Clips, Audio, Variables, and/or Copy Docs (`docs/*.md`). Call `describe_commands` for exact command JSON Schemas and examples; all timed values use exact integer zonda-time ticks (705_600_000 ticks/sec). Automatically records pre-turn and post-turn Time Travel Snapshots during AI turns.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": { "type": "string" },
                    "transaction": {
                        "type": "object",
                        "properties": {
                            "label": { "type": "string" },
                            "commands": { "type": "array", "items": { "type": "object" } }
                        },
                        "required": ["label", "commands"]
                    }
                },
                "required": ["transaction"],
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_RUN_MEDIA_TOOL.to_string(),
            description: "Run a non-destructive project-scoped media tool (`list_media`, `verify_media`, `probe_media`, `transcribe_media`, `start_media_job`, `image_gen`); source media files are never mutated.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": { "type": "string" },
                    "tool_name": {
                        "type": "string",
                        "enum": [
                            "list_media",
                            "verify_media",
                            "probe_media",
                            "transcribe_media",
                            "start_media_job",
                            "image_gen"
                        ]
                    },
                    "args": { "type": "object" }
                },
                "required": ["tool_name"],
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_RELOAD_PLUGINS.to_string(),
            description: "Reload built-in, global, and project-local declarative plugins and Platform Presets.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": { "type": "string" }
                },
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_RENDER_FRAME.to_string(),
            description: "Render a static Deliverable Page (by 0-based `page_index`) or a timed Deliverable frame (by exact integer `zonda-time` `ticks`, 705_600_000 ticks/sec) to PNG under `<project>/.zonda/cache/qa/` for visual QA, with optional `show_safe_zones` guide overlays and optional read-only `snapshot_id` rendering. Automatically returns deterministic layout `diagnostics` (`font_fallback` when a text layer's `font_family` is not bundled or imported, or lacks a character, `text_overflow`, `out_of_bounds`, `safe_zone_violation`, `text_shape_collision`, capped at 64 entries — call `inspect_layout_diagnostics` for `truncated` and `total_count`) alongside the rendered image.".to_string(),
            input_schema: render_frame_target_input_schema(
                "Deliverable identifier to render.",
                true,
                true,
            ),
        },
        McpToolDescriptor {
            name: MCP_TOOL_DESCRIBE_COMMANDS.to_string(),
            description: "Describe available zonda-proto Transaction commands and return exact JSON Schemas and examples (optionally filtered by command name or category).".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": {
                        "type": "string",
                        "description": "Canonical project directory path (optional when using a session-scoped MCP token)."
                    },
                    "filter": {
                        "type": "string",
                        "description": "Optional command name or category filter (for example `audio`, `layer`, `timeline`, or `update_clip`)."
                    }
                },
                "required": [],
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_LIST_PLUGINS.to_string(),
            description: "List loaded declarative packs (Brand Kits, Platform Presets, caption styles, shaders, social copy templates, media tools, and active/disabled skills).".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": {
                        "type": "string",
                        "description": "Canonical project directory path (optional when using a session-scoped MCP token)."
                    },
                    "kind": {
                        "type": "string",
                        "enum": [
                            "all",
                            "brand_kits",
                            "platform_presets",
                            "caption_styles",
                            "shaders",
                            "social_copy",
                            "media_tools",
                            "skills"
                        ],
                        "description": "Optional plugin category to list; defaults to `all`."
                    }
                },
                "required": [],
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_APPLY_BRAND_KIT.to_string(),
            description: "Apply a declarative Brand Kit to the active Project, binding its tokens and metadata into Project Variables.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": { "type": "string" },
                    "brand_kit_id": { "type": "string", "description": "Brand Kit identifier (for example `zonda.brand.studio-ember`)." }
                },
                "required": ["brand_kit_id"],
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_APPLY_PLATFORM_PRESET.to_string(),
            description: "Apply a declarative Platform Preset (dimensions, frame rate, duration, safe zones) to a Composition.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": { "type": "string" },
                    "composition_id": { "type": "string" },
                    "preset_id": { "type": "string", "description": "Platform Preset identifier such as `9:16` or `1:1`." }
                },
                "required": ["composition_id", "preset_id"],
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_APPLY_CAPTION_STYLE.to_string(),
            description: "Apply a declarative caption style preset to caption clips on a timed Composition track.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": { "type": "string" },
                    "composition_id": { "type": "string" },
                    "track_id": { "type": "string" },
                    "preset_id": { "type": "string" },
                    "clip_ids": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional caption clip IDs to style; defaults to all caption clips on the track."
                    }
                },
                "required": ["composition_id", "track_id", "preset_id"],
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_APPLY_SHADER_FILTER.to_string(),
            description: "Apply a declarative WGSL shader filter to a page layer, clip, composition, or deliverable target with validated parameter overrides.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": { "type": "string" },
                    "shader_id": { "type": "string" },
                    "target": {
                        "type": "object",
                        "description": "Target binding selector (for example a page layer, track clip, composition, or deliverable)."
                    },
                    "binding_id": { "type": "string", "description": "Optional existing binding identifier to update." },
                    "params": { "type": "object", "description": "Shader parameter overrides matching the shader's declared parameter specs." }
                },
                "required": ["shader_id", "target"],
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_APPLY_CLIP_TRANSITION.to_string(),
            description: "Apply a declarative shader transition between two clips in a timed Composition.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": { "type": "string" },
                    "shader_id": { "type": "string" },
                    "composition_id": { "type": "string" },
                    "from_track_id": { "type": "string" },
                    "from_clip_id": { "type": "string" },
                    "to_track_id": { "type": "string" },
                    "to_clip_id": { "type": "string" },
                    "transition_id": { "type": "string", "description": "Optional existing transition identifier to update." },
                    "params": { "type": "object", "description": "Shader parameter overrides matching the transition shader's declared parameter specs." }
                },
                "required": [
                    "shader_id",
                    "composition_id",
                    "from_track_id",
                    "from_clip_id",
                    "to_track_id",
                    "to_clip_id"
                ],
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_INSTANTIATE_COPY_TEMPLATE.to_string(),
            description: "Instantiate a declarative Copy Template into a Markdown Copy Doc attached to a Deliverable.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": { "type": "string" },
                    "deliverable_id": { "type": "string" },
                    "template_id": { "type": "string" },
                    "copy_doc_id": { "type": "string" },
                    "title": { "type": "string" },
                    "path": { "type": "string", "description": "Optional project-relative Copy Doc path under `docs/`." },
                    "language": { "type": "string", "description": "Optional BCP-47 content language tag." },
                    "overwrite_existing": { "type": "boolean" }
                },
                "required": ["deliverable_id", "template_id"],
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_EVALUATE_COPY_GUIDE.to_string(),
            description: "Evaluate Copy Guide rules and platform constraints against a Deliverable Copy Doc, a Copy Doc path, or inline content.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": { "type": "string" },
                    "deliverable_id": { "type": "string" },
                    "copy_doc_id": { "type": "string" },
                    "copy_doc_path": { "type": "string" },
                    "content": { "type": "string" },
                    "platform_id": { "type": "string" }
                },
                "required": [],
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_TRANSCRIBE_MEDIA.to_string(),
            description: "Transcribe audio from Smart Media or a source path via a configured media tool (direct OS argv, bounded timeout) and persist the transcript for captions.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": { "type": "string" },
                    "composition_id": { "type": "string" },
                    "media_id": { "type": "string" },
                    "source_path": { "type": "string" },
                    "language": { "type": "string", "description": "BCP-47 language tag for transcription (for example `en` or `es-419`)." },
                    "tool_id": { "type": "string" },
                    "model_path": { "type": "string" }
                },
                "required": ["composition_id", "language"],
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_IMPORT_MEDIA.to_string(),
            description: "Non-destructively import a source image, video, audio, or font (`.ttf`, `.otf`) file into Smart Media (Copied Asset, OS Reflink, or Path Reference; source files are never mutated). Importing a font returns its `font_family`, the name to use in text styles, and its `font_usage`: `used`, `shadowed` (another font of that family is used first) or `not_loaded` (the fonts of the Project are too many or too large together). `font_replaces` lists the media ids of imported fonts that text used first, at some weights or all, until this import. It does not report text taken over from a bundled font, or single characters that another font filled in.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": { "type": "string" },
                    "source_path": { "type": "string", "description": "Source media file path (canonical traversal guards apply)." },
                    "media_id": { "type": "string", "description": "Optional explicit Smart Media record identifier." }
                },
                "required": ["source_path"],
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_MEDIA_STATUS.to_string(),
            description: "Report Smart Media status for the Project, including missing, broken, and path-referenced media records.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": { "type": "string" }
                },
                "required": [],
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_RELINK_MEDIA.to_string(),
            description: "Relink an existing Smart Media record to a new canonical source path and refresh its metadata.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": { "type": "string" },
                    "media_id": { "type": "string" },
                    "new_source_path": { "type": "string" }
                },
                "required": ["media_id", "new_source_path"],
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_CONSOLIDATE_MEDIA.to_string(),
            description: "Consolidate path-referenced Smart Media records into `<project>/assets/` without mutating source files.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": { "type": "string" },
                    "media_id": { "type": "string", "description": "Optional single Smart Media record to consolidate; defaults to all path-referenced records." }
                },
                "required": [],
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_EXPORT_START.to_string(),
            description: "Start a tracked asynchronous Export Job for a Deliverable into `<project>/exports/` and broadcast export progress updates.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": { "type": "string" },
                    "deliverable_id": { "type": "string" },
                    "format": { "type": "string", "description": "Optional export format override such as `png`, `mp4`, or `jpg`." },
                    "output_name": { "type": "string", "description": "Optional output file name without directories." }
                },
                "required": ["deliverable_id"],
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_EXPORT_STATUS.to_string(),
            description: "Get the status of one tracked Export Job by `job_id`, or list all tracked Export Jobs for the Project when omitted.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": { "type": "string" },
                    "job_id": { "type": "string" }
                },
                "required": [],
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_EXPORT_CANCEL.to_string(),
            description: "Request cancellation of a tracked Export Job.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": { "type": "string" },
                    "job_id": { "type": "string" }
                },
                "required": ["job_id"],
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_UNDO.to_string(),
            description: "Undo the last Project revision with automatic Time Travel Snapshot capture during AI turns.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": { "type": "string" }
                },
                "required": [],
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_REDO.to_string(),
            description: "Redo the last undone Project revision with automatic Time Travel Snapshot capture during AI turns.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": { "type": "string" }
                },
                "required": [],
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_LIST_SNAPSHOTS.to_string(),
            description: "List Time Travel Snapshots recorded for the Project.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": { "type": "string" }
                },
                "required": [],
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_CREATE_SNAPSHOT.to_string(),
            description: "Create a named Time Travel Snapshot of the current Project state.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": { "type": "string" },
                    "label": { "type": "string" }
                },
                "required": [],
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_RESTORE_SNAPSHOT.to_string(),
            description: "Restore the Project to a Time Travel Snapshot by ID with automatic Time Travel Snapshot capture during AI turns.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": { "type": "string" },
                    "snapshot_id": { "type": "string" }
                },
                "required": ["snapshot_id"],
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_CREATE_BRAND_KIT.to_string(),
            description: "Author or update a validated project-local declarative Brand Kit manifest (palette, typography, font sizes, optional logo, and voice notes) under `<project>/plugins/` and reload plugin discovery. This tool does not automatically apply the Brand Kit to the Project; call `list_plugins` to verify discovery and `apply_brand_kit` to perform the atomic, undoable, snapshot-covered Project mutation.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": {
                        "type": "string",
                        "description": "Canonical project directory path (optional when using a session-scoped MCP token)."
                    },
                    "id": {
                        "type": "string",
                        "description": "Unique Brand Kit plugin identifier (for example `acme.brand.sunset`)."
                    },
                    "name": {
                        "type": "string",
                        "description": "Human-readable Brand Kit display name."
                    },
                    "version": {
                        "type": "string",
                        "description": "Brand Kit manifest version string (for example `1.0.0`)."
                    },
                    "description": {
                        "type": "string",
                        "description": "Optional summary describing the Brand Kit."
                    },
                    "palette": {
                        "type": "object",
                        "description": "Named palette color tokens mapped to `#RRGGBB` / `#RRGGBBAA` hex strings or `{ r, g, b, a }` RGBA objects (1 to 64 entries).",
                        "additionalProperties": {
                            "oneOf": [
                                { "type": "string" },
                                {
                                    "type": "object",
                                    "properties": {
                                        "r": { "type": "number", "minimum": 0.0, "maximum": 1.0 },
                                        "g": { "type": "number", "minimum": 0.0, "maximum": 1.0 },
                                        "b": { "type": "number", "minimum": 0.0, "maximum": 1.0 },
                                        "a": { "type": "number", "minimum": 0.0, "maximum": 1.0 }
                                    },
                                    "required": ["r", "g", "b", "a"],
                                    "additionalProperties": false
                                }
                            ]
                        }
                    },
                    "typography": {
                        "type": "object",
                        "description": "Optional named typography font-family tokens (for example `{ \"heading\": \"Liberation Serif\", \"body\": \"Liberation Sans\" }`). Use a bundled family (`Liberation Sans`, `Liberation Serif`, `Liberation Mono`) or one imported with `import_media`.",
                        "additionalProperties": { "type": "string" }
                    },
                    "font_sizes": {
                        "type": "object",
                        "description": "Optional named font-size scalar tokens in canvas pixels (`[1.0, 1024.0]`).",
                        "additionalProperties": { "type": "number" }
                    },
                    "logo_path": {
                        "type": "string",
                        "description": "Optional project-relative logo asset path strictly inside the Project (for example `assets/logo.png`)."
                    },
                    "voice_notes": {
                        "type": "string",
                        "description": "Optional brand tone and voice notes (bounded UTF-8 text)."
                    },
                    "overwrite": {
                        "type": "boolean",
                        "default": false,
                        "description": "When true, atomically replaces an existing project-local Brand Kit manifest with the same id; defaults to false."
                    }
                },
                "required": ["id", "name", "version", "palette"],
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_LIST_PROJECTS.to_string(),
            description: "List recent Zonda Projects from the Project registry (metadata only: project_dir, title, last_opened; newest first). Does not read Project contents or Copy Docs of other Projects; the current chat thread remains bound to its current Project.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": {
                        "type": "string",
                        "description": "Optional canonical project directory path (accepted per session scoping conventions)."
                    }
                },
                "required": [],
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_CREATE_PROJECT.to_string(),
            description: "Create a new Zonda Project strictly inside the daemon's default Projects root (validating the name with zonda-doc rules), register it in ProjectRegistry, and open a daemon session. Does not rebind the current chat thread to the new Project; call `switch_project` (or ask the user to switch in the Zonda UI and start a new chat there) to work inside it.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name": {
                        "type": "string",
                        "description": "Project display and folder name validated by zonda-doc rules (created strictly under the daemon's default Projects root; no arbitrary path)."
                    }
                },
                "required": ["name"],
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_OPEN_PROJECT.to_string(),
            description: "Validate and open an existing Zonda Project directory containing zonda.json, cache its daemon session, and record it in ProjectRegistry. The current chat thread stays bound to its original Project; call `switch_project` to switch the Zonda UI to it for new chats.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": {
                        "type": "string",
                        "description": "Path to an existing Zonda Project directory containing zonda.json (traversal and symlinks are rejected)."
                    }
                },
                "required": ["project_dir"],
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_SWITCH_PROJECT.to_string(),
            description: "Open a registered or valid existing Zonda Project and request the Zonda UI to switch its active workspace to it. The current chat thread remains bound to its original Project and is not rebound mid-flight; once the Zonda UI switches, start or continue chat in the switched Project to receive a fresh project-scoped MCP token.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": {
                        "type": "string",
                        "description": "Path to a registered or valid existing Zonda Project directory to switch the Zonda UI to."
                    }
                },
                "required": ["project_dir"],
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_DELETE_PROJECT.to_string(),
            description: "Non-destructively delete an idle registered Zonda Project by atomically moving its directory into daemon-managed trash (`<config_dir>/trash/...`) and removing it from ProjectRegistry. Refuses to delete the current chat thread's bound Project or any Project with an active chat turn, session, or export job; requires `confirm_title` to exactly match the registered Project title.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": {
                        "type": "string",
                        "description": "Path to the registered idle Zonda Project directory to move to trash (traversal and symlinks are rejected)."
                    },
                    "confirm_title": {
                        "type": "string",
                        "description": "Exact registered Project title required to confirm moving the Project to trash."
                    }
                },
                "required": ["project_dir", "confirm_title"],
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_MEDIA_JOB_STATUS.to_string(),
            description: "Inspect a single tracked asynchronous Media Job by `job_id`, or list all tracked Media Jobs for the Project (including progress, state, and imported Smart Media `asset_id` / `relative_path`).".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": { "type": "string" },
                    "job_id": {
                        "type": "string",
                        "description": "Optional tracked Media Job identifier; omit to list all Media Jobs for the Project."
                    }
                },
                "required": [],
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_MEDIA_JOB_CANCEL.to_string(),
            description: "Cancel an active (`queued` or `running`) tracked asynchronous Media Job for the Project.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": { "type": "string" },
                    "job_id": {
                        "type": "string",
                        "description": "Tracked Media Job identifier to cancel."
                    }
                },
                "required": ["job_id"],
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_GENERATE_IMAGE.to_string(),
            description: "Generate a raster image (PNG, JPG, or WebP) via a configured `image_gen` Media Tool (discoverable with `list_plugins`), import it non-destructively into `<project>/assets/` via Smart Media with sanitized provenance, and optionally place it as an undoable Image Layer on a target Deliverable Page.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": { "type": "string" },
                    "tool_id": {
                        "type": "string",
                        "description": "Optional installed `image_gen` Media Tool ID; omit when exactly one `image_gen` tool is configured."
                    },
                    "prompt": {
                        "type": "string",
                        "description": "Bounded UTF-8 text prompt describing the image to generate."
                    },
                    "negative_prompt": {
                        "type": "string",
                        "description": "Optional bounded negative prompt describing elements to avoid."
                    },
                    "width": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Optional target pixel width (must be paired with `height`)."
                    },
                    "height": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Optional target pixel height (must be paired with `width`)."
                    },
                    "aspect_ratio": {
                        "type": "string",
                        "description": "Optional target aspect ratio in `W:H` format (for example `1:1`, `4:5`, `9:16`, `16:9`)."
                    },
                    "seed": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "Optional deterministic generation seed."
                    },
                    "reference_asset_ids": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional read-only Smart Media IDs resolved to local paths as references."
                    },
                    "placement": {
                        "type": "object",
                        "properties": {
                            "deliverable_id": { "type": "string" },
                            "page_index": { "type": "integer", "minimum": 0 },
                            "layer_name": { "type": "string" }
                        },
                        "required": ["deliverable_id"],
                        "additionalProperties": false,
                        "description": "Optional target Deliverable Page where an undoable Image Layer will be placed atomically."
                    }
                },
                "required": ["prompt"],
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_MATTE_SEGMENT.to_string(),
            description: "Remove the background from an image Smart Media asset or Image Layer non-destructively via a configured `matte_segment` Media Tool, importing an RGBA PNG cutout into `<project>/assets/` with provenance and optionally applying `replace_layer_asset` or `add_layer_above` atomically while preserving `Transform2D`.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": { "type": "string" },
                    "asset_id": {
                        "type": "string",
                        "description": "Source image Smart Media asset ID (optional when `layer_id` targets an Image Layer)."
                    },
                    "composition_id": {
                        "type": "string",
                        "description": "Optional static Composition ID containing the target Image Layer."
                    },
                    "page_id": {
                        "type": "string",
                        "description": "Optional static Page ID containing the target Image Layer."
                    },
                    "layer_id": {
                        "type": "string",
                        "description": "Target Image Layer ID (required for `replace_layer_asset` and `add_layer_above`)."
                    },
                    "tool_id": {
                        "type": "string",
                        "description": "Optional configured `matte_segment` Media Tool ID; omit to auto-select the configured tool."
                    },
                    "foreground_hint": {
                        "type": "object",
                        "description": "Optional normalized foreground subject hint (`point` or `box` in [0.0, 1.0]).",
                        "oneOf": [
                            {
                                "type": "object",
                                "properties": {
                                    "kind": { "const": "point" },
                                    "x": { "type": "number", "minimum": 0.0, "maximum": 1.0 },
                                    "y": { "type": "number", "minimum": 0.0, "maximum": 1.0 }
                                },
                                "required": ["kind", "x", "y"],
                                "additionalProperties": false
                            },
                            {
                                "type": "object",
                                "properties": {
                                    "kind": { "const": "box" },
                                    "x": { "type": "number", "minimum": 0.0, "maximum": 1.0 },
                                    "y": { "type": "number", "minimum": 0.0, "maximum": 1.0 },
                                    "width": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 1.0 },
                                    "height": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 1.0 }
                                },
                                "required": ["kind", "x", "y", "width", "height"],
                                "additionalProperties": false
                            }
                        ]
                    },
                    "apply_mode": {
                        "type": "string",
                        "enum": ["import_only", "replace_layer_asset", "add_layer_above"],
                        "description": "How to apply the imported RGBA cutout asset (`import_only`, `replace_layer_asset`, or `add_layer_above`)."
                    }
                },
                "required": [],
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_AUDIO_SYNTH.to_string(),
            description: "Synthesize voiceover audio from inline UTF-8 text or a Markdown Copy Doc (`docs/*.md`) via a configured local or BYOK `audio_synth` Media Tool, probe its exact duration in `zonda-time` ticks, import it non-destructively into `<project>/assets/` with provenance, and optionally place an audio Clip onto a timed Composition's audio Track inside an atomic Transaction.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": {
                        "type": "string",
                        "description": "Canonical project directory path (optional when using a session-scoped MCP token)."
                    },
                    "text": {
                        "type": "string",
                        "description": "Bounded inline UTF-8 narration text (mutually exclusive with `copy_doc_path`)."
                    },
                    "copy_doc_path": {
                        "type": "string",
                        "description": "Canonical project-relative Copy Doc path under `docs/*.md` (mutually exclusive with `text`)."
                    },
                    "language": {
                        "type": "string",
                        "description": "Generic BCP-47 language tag (for example `en`, `es-419`, `ja`, `fr-CA`, or `pt-BR`)."
                    },
                    "tool_id": {
                        "type": "string",
                        "description": "Optional registered `audio_synth` Media Tool identifier; defaults to the first configured `audio_synth` tool."
                    },
                    "voice_id": {
                        "type": "string",
                        "description": "Optional provider-specific voice identifier."
                    },
                    "speed": {
                        "type": "number",
                        "minimum": 0.25,
                        "maximum": 4.0,
                        "description": "Optional finite speech speed multiplier within `[0.25, 4.0]`."
                    },
                    "deliverable_id": {
                        "type": "string",
                        "description": "Optional timed Deliverable identifier to place the generated audio Clip onto."
                    },
                    "track_id": {
                        "type": "string",
                        "description": "Optional target audio Track identifier (requires `deliverable_id`; created automatically if not present)."
                    },
                    "timeline_start_ticks": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "Optional exact `zonda-time` integer start tick (705_600_000 ticks/sec; requires `deliverable_id`, defaults to `0`)."
                    }
                },
                "required": ["language"],
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_VIDEO_GEN.to_string(),
            description: "Start a tracked asynchronous AI video generation (`video_gen`) Media Job via a configured BYOK HTTPS/poll provider or local CLI tool, importing the probed video non-destructively into `<project>/assets/` with provenance and optionally placing an atomic undoable video Clip (plus linked AudioClip when audio is present) onto a timed Composition's Timeline at exact `zonda-time` ticks. Poll completion with `media_job_status`.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": { "type": "string" },
                    "tool_id": {
                        "type": "string",
                        "description": "Optional Media Tool plugin identifier (`kind: video_gen`)."
                    },
                    "prompt": {
                        "type": "string",
                        "description": "Bounded UTF-8 text prompt describing the video to generate (1..=4096 bytes)."
                    },
                    "reference_image_asset_id": {
                        "type": "string",
                        "description": "Optional Smart Media image asset ID used read-only as start/reference frame."
                    },
                    "end_frame_asset_id": {
                        "type": "string",
                        "description": "Optional Smart Media image asset ID used read-only as end frame."
                    },
                    "aspect_ratio": {
                        "type": "string",
                        "description": "Optional aspect ratio in `W:H` format (for example `16:9` or `9:16`)."
                    },
                    "duration_secs": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 60,
                        "description": "Optional target clip duration in whole seconds (1..=60)."
                    },
                    "seed": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "Optional deterministic provider seed."
                    },
                    "deliverable_id": {
                        "type": "string",
                        "description": "Optional timed Deliverable ID to place the generated clip onto its Timeline."
                    },
                    "track_id": {
                        "type": "string",
                        "description": "Optional existing video Track ID on the Deliverable's Timeline."
                    },
                    "timeline_start_ticks": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "Optional exact non-negative `zonda-time` start tick on the Timeline (705_600_000 ticks/sec)."
                    }
                },
                "required": ["prompt"],
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_INPAINT_EDIT.to_string(),
            description: "Run non-destructive masked image Magic Erase (empty/omitted prompt) or Generative Fill (with prompt) on an Image Layer or Smart Media asset, saving a new Smart Media asset in `assets/` with provenance metadata and optionally committing an atomic undoable layer update preserving `Transform2D`.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project_dir": { "type": "string" },
                    "asset_id": {
                        "type": "string",
                        "description": "Optional source Image Smart Media ID (inferred from `layer_id` when omitted)."
                    },
                    "composition_id": {
                        "type": "string",
                        "description": "Optional static Composition ID containing `layer_id`."
                    },
                    "page_id": {
                        "type": "string",
                        "description": "Optional Page ID containing `layer_id`."
                    },
                    "layer_id": {
                        "type": "string",
                        "description": "Optional target unlocked Image Layer ID (required for `replace_layer_asset` and `add_layer_above`)."
                    },
                    "tool_id": {
                        "type": "string",
                        "description": "Optional registered `inpaint_edit` Media Tool plugin ID; defaults to the first registered `inpaint_edit` tool."
                    },
                    "mask": {
                        "description": "Tagged mask specification (`normalized_rects`, `brush_strokes`, or `cache_mask_path` strictly under `.zonda/cache/`).",
                        "oneOf": [
                            {
                                "type": "object",
                                "properties": {
                                    "kind": { "const": "normalized_rects" },
                                    "rects": {
                                        "type": "array",
                                        "minItems": 1,
                                        "items": {
                                            "type": "object",
                                            "properties": {
                                                "x": { "type": "number", "minimum": 0.0, "maximum": 1.0 },
                                                "y": { "type": "number", "minimum": 0.0, "maximum": 1.0 },
                                                "width": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 1.0 },
                                                "height": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 1.0 }
                                            },
                                            "required": ["x", "y", "width", "height"],
                                            "additionalProperties": false
                                        }
                                    }
                                },
                                "required": ["kind", "rects"],
                                "additionalProperties": false
                            },
                            {
                                "type": "object",
                                "properties": {
                                    "kind": { "const": "brush_strokes" },
                                    "strokes": {
                                        "type": "array",
                                        "minItems": 1,
                                        "items": {
                                            "type": "object",
                                            "properties": {
                                                "points": {
                                                    "type": "array",
                                                    "minItems": 1,
                                                    "items": {
                                                        "type": "object",
                                                        "properties": {
                                                            "x": { "type": "number", "minimum": 0.0, "maximum": 1.0 },
                                                            "y": { "type": "number", "minimum": 0.0, "maximum": 1.0 }
                                                        },
                                                        "required": ["x", "y"],
                                                        "additionalProperties": false
                                                    }
                                                },
                                                "radius": { "type": "number", "exclusiveMinimum": 0.0, "maximum": 1.0 }
                                            },
                                            "required": ["points", "radius"],
                                            "additionalProperties": false
                                        }
                                    }
                                },
                                "required": ["kind", "strokes"],
                                "additionalProperties": false
                            },
                            {
                                "type": "object",
                                "properties": {
                                    "kind": { "const": "cache_mask_path" },
                                    "path": {
                                        "type": "string",
                                        "description": "Relative `.zonda/cache/**/*.png` path within the Project folder."
                                    }
                                },
                                "required": ["kind", "path"],
                                "additionalProperties": false
                            }
                        ]
                    },
                    "prompt": {
                        "type": "string",
                        "description": "Optional UTF-8 edit prompt: empty/omitted triggers Magic Erase; non-empty triggers Generative Fill."
                    },
                    "seed": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "Optional deterministic provider seed."
                    },
                    "apply_mode": {
                        "type": "string",
                        "enum": ["import_only", "replace_layer_asset", "add_layer_above"],
                        "description": "How to apply the newly imported Smart Media result (defaults to `import_only`)."
                    }
                },
                "required": ["mask"],
                "additionalProperties": false
            }),
        },
        McpToolDescriptor {
            name: MCP_TOOL_INSPECT_LAYOUT_DIAGNOSTICS.to_string(),
            description: "Fast, render-free layout and text-overflow diagnostics check for a static Deliverable Page (`page_index`) or timed Deliverable frame (`ticks`). Returns deterministic `font_fallback`, `text_overflow`, `out_of_bounds`, `safe_zone_violation`, and `text_shape_collision` findings identical to `render_frame` without invoking GPU rendering.".to_string(),
            input_schema: render_frame_target_input_schema(
                "Deliverable identifier to inspect.",
                false,
                false,
            ),
        },
    ]
}

fn render_frame_target_schema_props() -> serde_json::Map<String, Value> {
    let mut props = serde_json::Map::new();
    props.insert(
        "target".to_string(),
        json!({
            "description": "Explicit frame target: either `{ \"kind\": \"page\", \"page_index\": <u64> }` for static Compositions or `{ \"kind\": \"tick\", \"ticks\": <i64> }` for timed Compositions.",
            "oneOf": [
                {
                    "type": "object",
                    "properties": {
                        "kind": { "type": "string", "const": "page" },
                        "page_index": { "type": "integer", "minimum": 0 }
                    },
                    "required": ["page_index"],
                    "additionalProperties": false
                },
                {
                    "type": "object",
                    "properties": {
                        "kind": { "type": "string", "const": "tick" },
                        "ticks": { "type": "integer", "minimum": 0 }
                    },
                    "required": ["ticks"],
                    "additionalProperties": false
                }
            ]
        }),
    );
    props.insert(
        "page_index".to_string(),
        json!({
            "type": "integer",
            "minimum": 0,
            "description": "Shorthand 0-based static Page index (mutually exclusive with `target` and `ticks`)."
        }),
    );
    props.insert(
        "ticks".to_string(),
        json!({
            "type": "integer",
            "minimum": 0,
            "description": "Shorthand exact `zonda-time` integer tick (705_600_000 ticks/sec; mutually exclusive with `target` and `page_index`)."
        }),
    );
    props
}

fn render_frame_target_input_schema(
    deliverable_description: &str,
    include_safe_zones: bool,
    include_snapshot_id: bool,
) -> Value {
    let mut props = serde_json::Map::new();
    props.insert(
        "project_dir".to_string(),
        json!({
            "type": "string",
            "description": "Canonical project directory path (optional when using a session-scoped MCP token)."
        }),
    );
    props.insert(
        "deliverable_id".to_string(),
        json!({
            "type": "string",
            "description": deliverable_description
        }),
    );
    props.extend(render_frame_target_schema_props());
    if include_safe_zones {
        props.insert(
            "show_safe_zones".to_string(),
            json!({
                "type": "boolean",
                "default": false,
                "description": "When true, draws action-safe and title-safe overlays from the applied Platform Preset (or standard 90%/80% guides)."
            }),
        );
    }
    if include_snapshot_id {
        props.insert(
            "snapshot_id".to_string(),
            json!({
                "type": "string",
                "description": "Optional Time Travel Snapshot ID in `.zonda/history.db` to render read-only without mutating live project state."
            }),
        );
    }
    json!({
        "type": "object",
        "properties": Value::Object(props),
        "required": ["deliverable_id"],
        "additionalProperties": false
    })
}

/// Constructs and validates the standard loopback HTTP [`McpServerConfig`] entry for Zonda's
/// token-gated MCP server, suitable for passing in ACP `session/new` (`mcpServers`).
pub fn build_zonda_mcp_server_config(
    url: &str,
    bearer_token: &str,
) -> Result<McpServerConfig, AcpError> {
    if bearer_token.is_empty()
        || bearer_token
            .chars()
            .any(|c| c.is_ascii_whitespace() || c.is_control())
    {
        return Err(AcpError::InvalidProfile {
            field: "mcp_server.bearer_token",
            reason: "bearer token must be non-empty without whitespace or control characters",
        });
    }

    validate_loopback_http_url(url)?;

    let mut headers = BTreeMap::new();
    headers.insert(
        "Authorization".to_string(),
        format!("Bearer {bearer_token}"),
    );

    let cfg = McpServerConfig {
        name: ZONDA_MCP_SERVER_NAME.to_string(),
        transport: McpTransport::Http {
            url: url.to_string(),
            headers,
        },
    };
    validate_mcp_server_config(&cfg)?;
    Ok(cfg)
}

/// Validates an [`McpServerConfig`] before passing it to an external ACP agent in `session/new`,
/// enforcing HTTPS or loopback-only HTTP endpoints, header safety, and no shell
/// interpreters in `Stdio` commands.
pub fn validate_mcp_server_config(cfg: &McpServerConfig) -> Result<(), AcpError> {
    if cfg.name.trim().is_empty() || cfg.name.chars().any(char::is_control) {
        return Err(AcpError::InvalidProfile {
            field: "mcp_server.name",
            reason: "MCP server name must be non-empty without control characters",
        });
    }

    match &cfg.transport {
        McpTransport::Http { url, headers } => {
            if url.starts_with("https://") {
                validate_https_url(url).map_err(|reason| AcpError::InvalidProfile {
                    field: "mcp_server.url",
                    reason,
                })?;
            } else if url.starts_with("http://") {
                validate_loopback_http_url(url)?;
            } else {
                return Err(AcpError::InvalidProfile {
                    field: "mcp_server.url",
                    reason: "MCP HTTP URL must use `https://` or loopback `http://`",
                });
            }
            let mut seen_headers = std::collections::BTreeSet::new();
            for (k, v) in headers {
                if k.trim().is_empty()
                    || k.chars()
                        .any(|c| c.is_control() || c.is_ascii_whitespace() || c == ':')
                {
                    return Err(AcpError::InvalidProfile {
                        field: "mcp_server.headers",
                        reason: "HTTP header name is invalid",
                    });
                }
                if !seen_headers.insert(k.to_ascii_lowercase()) {
                    return Err(AcpError::InvalidProfile {
                        field: "mcp_server.headers",
                        reason: "duplicate HTTP header name",
                    });
                }
                if v.chars().any(char::is_control) {
                    return Err(AcpError::InvalidProfile {
                        field: "mcp_server.headers",
                        reason: "HTTP header value cannot contain control characters",
                    });
                }
            }
            Ok(())
        }
        McpTransport::Stdio { command, args, env } => {
            if command.trim().is_empty()
                || command.contains('\0')
                || command.chars().any(char::is_control)
            {
                return Err(AcpError::InvalidProfile {
                    field: "mcp_server.command",
                    reason: "stdio MCP command cannot be empty or contain control/NUL characters",
                });
            }
            validate_stdio_command_no_traversal(command)?;
            if is_shell_interpreter(command) {
                return Err(AcpError::InvalidProfile {
                    field: "mcp_server.command",
                    reason: "shell interpreters and command wrappers are forbidden for stdio MCP commands",
                });
            }
            for arg in args {
                if arg.contains('\0') {
                    return Err(AcpError::InvalidProfile {
                        field: "mcp_server.args",
                        reason: "stdio MCP args cannot contain NUL bytes",
                    });
                }
            }
            for (k, v) in env {
                if k.is_empty() || k.contains('=') || k.contains('\0') || v.contains('\0') {
                    return Err(AcpError::InvalidProfile {
                        field: "mcp_server.env",
                        reason: "stdio MCP env entries are invalid",
                    });
                }
            }
            Ok(())
        }
    }
}

fn validate_loopback_http_url(url: &str) -> Result<(), AcpError> {
    validate_loopback_http_url_str(url).map_err(|reason| AcpError::InvalidProfile {
        field: "mcp_server.url",
        reason,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_frame_and_inspect_layout_diagnostics_share_target_schema_and_document_diagnostics() {
        let descriptors = zonda_mcp_tool_descriptors();
        let render = descriptors
            .iter()
            .find(|d| d.name == MCP_TOOL_RENDER_FRAME)
            .expect("render_frame descriptor");
        let inspect = descriptors
            .iter()
            .find(|d| d.name == MCP_TOOL_INSPECT_LAYOUT_DIAGNOSTICS)
            .expect("inspect_layout_diagnostics descriptor");

        assert!(
            render.description.contains("diagnostics")
                && render.description.contains("64")
                && render.description.contains(MCP_TOOL_INSPECT_LAYOUT_DIAGNOSTICS),
            "render_frame description must document automatic diagnostics cap and inspect_layout_diagnostics: {}",
            render.description
        );
        for key in ["target", "page_index", "ticks"] {
            assert_eq!(
                render.input_schema["properties"][key],
                inspect.input_schema["properties"][key],
                "shared target schema property `{key}` must match across render_frame and inspect_layout_diagnostics"
            );
        }
        assert!(render.input_schema["properties"]["show_safe_zones"].is_object());
        assert!(inspect.input_schema["properties"]["show_safe_zones"].is_null());
    }
}
