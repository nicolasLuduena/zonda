use std::collections::BTreeMap;
use std::env;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use http::header::{CONTENT_TYPE, HOST, HeaderName, HeaderValue};
use http::{Method, Request};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use rustls::pki_types::ServerName;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::TcpStream;
use tokio::process::Command;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, broadcast, oneshot, watch};
use tokio::task::JoinHandle;
use zonda_acp::TurnSnapshotContext;
use zonda_doc::{
    AudioClip, AudioTrack, Clip, CompositionKind, Deliverable, DocError, INTERNALS_DIR_NAME, Layer,
    LayerKind, MAX_AUDIO_TRACKS, MAX_COPY_IMPORT_BYTES, MediaKind, MediaStorage, PROJECT_FILE_NAME,
    Page, Project, SmartMedia, Track, TrackKind, Transform2D, resolve_smart_media_path,
    sha256_bytes, validate_identifier, validate_json_depth, validate_label, validate_no_traversal,
};
use zonda_engine::EngineError;
use zonda_media::{ImportOptions, probe_audio, probe_video, smart_media_import};
use zonda_plugin::{
    ALLOWED_VIDEO_OUTPUT_EXTENSIONS, HttpAsyncBackendConfig, HttpEndpointPolicy, HttpMethod,
    MEDIA_PROVENANCE_EXT_NAMESPACE, MEDIA_PROVENANCE_SCHEMA_VERSION,
    MEDIA_PROVENANCE_SOURCE_ASSET_ID_KEY, MediaProvenanceEntry, MediaProvenanceExt,
    MediaToolBackend, MediaToolBackendKind, MediaToolKind, MediaToolManifest,
    ParsedHttpEndpointUrl, SubprocessBackendConfig, is_forbidden_endpoint_ip,
    is_sensitive_key_name, is_supported_audio_synth_extension, parse_validated_download_url,
    parse_validated_http_endpoint_url, read_media_provenance_ext, validate_http_download_url,
    validate_http_endpoint_url, validate_video_gen_manifest,
};
use zonda_proto::{
    AudioSynthRequest, AudioSynthResult, Command as ProtoCommand, ImageGenPlacement,
    ImageGenRequest, ImageGenResult, InpaintApplyMode, MAX_AUDIO_SYNTH_TEXT_BYTES,
    MAX_VIDEO_GEN_DURATION_SECS, MAX_VIDEO_GEN_PROMPT_BYTES, MIN_VIDEO_GEN_DURATION_SECS,
    MatteApplyMode, MatteSegmentResult, Transaction, VideoGenRequest, VideoGenResult,
    validate_aspect_ratio,
};
use zonda_render::{validate_raster_image_bytes, validate_rgba_png_file};
use zonda_time::{FrameRate, Rational, Ticks, TimeRange};

use crate::error::DaemonError;
use crate::inpaint::{
    InpaintJobContext, PARAM_MODE, PARAM_PROMPT, PARAM_SEED, PROV_APPLY_MODE, PROV_MASK_KIND,
    PROV_SOURCE_ASSET_ID, TempInpaintMaskGuard, materialize_inpaint_mask_temp_file,
    validate_inpaint_output_image,
};
use crate::media_tool::ensure_checked_subdir;
use crate::protocol::{
    AudioSynthResponse, MediaJobCancelResponse, MediaJobListResponse, MediaJobResponse,
    MediaJobStartRequest, WsServerMessage,
};
use crate::secrets::{UserSecretStore, redact_secrets_in_text};
use crate::server::{
    AppState, rollback_imported_asset_file, snapshot_existing_asset_files,
};
use crate::time::now_rfc3339;
use crate::tx_commit::commit_with_turn_context;

const MAX_TRACKED_PROJECTS: usize = 64;
const MAX_TRACKED_JOBS_PER_PROJECT: usize = 64;
const MAX_ACTIVE_MEDIA_JOBS: usize = 8;
/// Maximum number of concurrent pre-admission `CacheMaskPath` PNG decodes allowed across all
/// incoming `POST /v1/media-jobs/inpaint` requests, preventing unbounded memory amplification.
pub const MAX_CONCURRENT_CACHE_MASK_DECODES: usize = 2;
const MAX_STDERR_CAPTURE_BYTES: usize = 16 * 1024;
const MAX_STDERR_LINE_BYTES: usize = 4 * 1024;
const STDOUT_READ_CHUNK_BYTES: usize = 8 * 1024;
const MAX_JSON_RESPONSE_DEPTH: usize = 64;
const MAX_HTTP_BODY_BYTES: usize = 1024 * 1024;
/// Bounded HTTP submit body budget when a declarative `HttpAsync` tool embeds an inline
/// base64-encoded studio image (accommodates 25 MiB `MAX_COPY_IMPORT_BYTES` raw image -> ~33.4 MiB
/// base64 plus JSON envelope headroom).
const MAX_HTTP_MEDIA_BODY_BYTES: usize = 36 * 1024 * 1024;
const MAX_RENDERED_SUBPROCESS_ARG_BYTES: usize = zonda_proto::MAX_AUDIO_SYNTH_TEXT_BYTES + 4 * 1024;
const MAX_RENDERED_SUBPROCESS_TOTAL_ARGV_BYTES: usize = 256 * 1024;
const CACHE_DIR_NAME: &str = "cache";
const MEDIA_JOBS_CACHE_DIR_NAME: &str = "media_jobs";
const RESERVED_HOST_PATH_PLACEHOLDER_KEYS: [&str; 10] = [
    "output_path",
    "output_prefix",
    "input_path",
    "media_path",
    "input_image_path",
    "mask_path",
    "reference_paths",
    "text_file_path",
    "reference_image_path",
    "end_frame_path",
];

/// Safe binary media output extensions permitted pre-execution on generic `/v1/media-jobs/start`.
///
/// For `MediaToolKind::VideoGen` subprocess tools, `validate_video_gen_manifest` additionally
/// requires `mp4`/`mov`/`webm` upfront, and `import_and_commit_generated_artifact` strictly
/// enforces `mp4`/`mov`/`webm` + `probe_video` before importing any `video_gen` output.
const ALLOWED_GENERIC_MEDIA_OUTPUT_EXTENSIONS: [&str; 13] = [
    "mp4", "mov", "webm", "png", "jpg", "jpeg", "webp", "wav", "mp3", "flac", "ogg", "m4a", "aac",
];

fn validate_caller_media_job_params(params: &BTreeMap<String, Value>) -> Result<(), DaemonError> {
    for key in params.keys() {
        let lower = key.to_ascii_lowercase();
        if RESERVED_HOST_PATH_PLACEHOLDER_KEYS.contains(&lower.as_str()) {
            return Err(DaemonError::InvalidMediaToolRequest {
                reason: "caller params cannot supply reserved host path placeholder keys (output_path, output_prefix, input_path, media_path, input_image_path, reference_paths, text_file_path, reference_image_path, end_frame_path)",
            });
        }
    }
    Ok(())
}

/// Validates a generic `/v1/media-jobs/start` (or MCP `run_media_tool("start_media_job")`)
/// request upfront before spawning any job, resolving secrets, or executing a tool backend.
pub(crate) fn validate_generic_start_request(
    tool: &MediaToolManifest,
    req: &MediaJobStartRequest,
    http_policy: HttpEndpointPolicy,
) -> Result<(), DaemonError> {
    if tool.kind == MediaToolKind::AudioSynth {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "AudioSynth Media Tools must be invoked via audio_synth rather than generic media-jobs/start",
        });
    }
    if tool.kind == MediaToolKind::InpaintEdit {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "inpaint_edit tools must be started via POST /v1/media-jobs/inpaint or MCP inpaint_edit",
        });
    }
    tool.validate_with_policy(http_policy)?;
    validate_caller_media_job_params(&req.params)?;

    match tool.effective_backend() {
        MediaToolBackend::Subprocess(ref cfg) => {
            if tool.kind == MediaToolKind::VideoGen {
                validate_video_gen_manifest(tool, http_policy)?;
            } else if let Some(ext) = cfg.output_extension.as_deref() {
                validate_generic_output_extension(ext)?;
            }
        }
        MediaToolBackend::HttpAsync(ref cfg) => {
            validate_generic_output_extension(&cfg.result.output_extension)?;
        }
    }

    if tool.kind == MediaToolKind::VideoGen {
        validate_generic_video_gen_params(&req.params)?;
    }

    Ok(())
}

fn validate_generic_output_extension(ext: &str) -> Result<(), DaemonError> {
    let lower = ext.to_ascii_lowercase();
    if ALLOWED_GENERIC_MEDIA_OUTPUT_EXTENSIONS
        .iter()
        .any(|allowed| *allowed == lower)
    {
        Ok(())
    } else {
        Err(DaemonError::InvalidMediaToolRequest {
            reason: "media tool output_extension must be a supported safe media format",
        })
    }
}

fn validate_generic_video_gen_params(params: &BTreeMap<String, Value>) -> Result<(), DaemonError> {
    for (key, value) in params {
        match key.as_str() {
            "prompt" => {
                let Some(prompt) = value.as_str() else {
                    return Err(DaemonError::InvalidMediaToolRequest {
                        reason: "video_gen prompt parameter must be a string",
                    });
                };
                if prompt.trim().is_empty()
                    || prompt.len() > MAX_VIDEO_GEN_PROMPT_BYTES
                    || prompt.contains('\0')
                {
                    return Err(DaemonError::InvalidMediaToolRequest {
                        reason: "video_gen prompt must be non-empty, NUL-free, and within 4096 bytes",
                    });
                }
            }
            "aspect_ratio" => {
                let Some(ratio) = value.as_str() else {
                    return Err(DaemonError::InvalidMediaToolRequest {
                        reason: "video_gen aspect_ratio parameter must be a W:H string",
                    });
                };
                validate_aspect_ratio(ratio).map_err(DaemonError::Proto)?;
            }
            "duration_secs" => {
                let parsed = match value {
                    Value::Number(n) => n.as_i64(),
                    Value::String(s) => s.trim().parse::<i64>().ok(),
                    _ => None,
                };
                let Some(secs) = parsed else {
                    return Err(DaemonError::InvalidMediaToolRequest {
                        reason: "video_gen duration_secs must be an integer within 1..=60",
                    });
                };
                if secs < i64::from(MIN_VIDEO_GEN_DURATION_SECS)
                    || secs > i64::from(MAX_VIDEO_GEN_DURATION_SECS)
                {
                    return Err(DaemonError::InvalidMediaToolRequest {
                        reason: "video_gen duration_secs must be within 1..=60",
                    });
                }
            }
            "seed" => {
                let valid = match value {
                    Value::Number(n) => n.as_u64().is_some(),
                    Value::String(s) => s.trim().parse::<u64>().is_ok(),
                    _ => false,
                };
                if !valid {
                    return Err(DaemonError::InvalidMediaToolRequest {
                        reason: "video_gen seed must be a non-negative 64-bit integer",
                    });
                }
            }
            _ => {
                return Err(DaemonError::InvalidMediaToolRequest {
                    reason: "unsupported parameter for video_gen; use the typed video_gen endpoint for asset references and placement",
                });
            }
        }
    }
    Ok(())
}

static TEMP_ARTIFACT_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Typed identifier for a tracked asynchronous Media Job managed by `zondad`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct MediaJobId(pub String);

impl MediaJobId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for MediaJobId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl From<String> for MediaJobId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl fmt::Display for MediaJobId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Lifecycle state of a tracked asynchronous Media Job.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum MediaJobState {
    Queued,
    Running {
        progress: f32,
    },
    Succeeded {
        asset_id: String,
        relative_path: String,
    },
    Failed {
        reason: String,
    },
    Cancelled,
}

impl MediaJobState {
    pub const fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::Succeeded { .. } | Self::Failed { .. } | Self::Cancelled
        )
    }
}

/// Tracked snapshot of a single asynchronous Media Job managed by `zondad`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MediaJobRecord {
    pub job_id: MediaJobId,
    pub project_dir: String,
    pub tool_id: String,
    pub tool_kind: MediaToolKind,
    pub backend_kind: MediaToolBackendKind,
    pub state: MediaJobState,
    pub created_at: String,
    pub updated_at: String,
}

struct TrackedMediaJobEntry {
    record: MediaJobRecord,
    video_result: Option<VideoGenResult>,
    cancel_tx: watch::Sender<bool>,
    cancel_flag: Arc<AtomicBool>,
    task_handle: Option<JoinHandle<()>>,
}

/// Host-resolved media paths for typed `video_gen` and `inpaint_edit` jobs.
#[derive(Debug, Clone, Copy, Default)]
struct ResolvedVideoRefPaths<'a> {
    reference_image_path: Option<&'a Path>,
    end_frame_path: Option<&'a Path>,
    input_image_path: Option<&'a Path>,
    mask_path: Option<&'a Path>,
}

/// Additional execution context for typed `video_gen` Media Tool jobs.
pub(crate) struct VideoGenJobOptions {
    pub(crate) request: VideoGenRequest,
    pub(crate) reference_image_path: Option<PathBuf>,
    pub(crate) end_frame_path: Option<PathBuf>,
}

#[derive(Default)]
struct MediaJobStore {
    by_project: BTreeMap<PathBuf, Vec<TrackedMediaJobEntry>>,
}

impl MediaJobStore {
    fn active_job_count(&self) -> usize {
        self.by_project
            .values()
            .flat_map(|jobs| jobs.iter())
            .filter(|e| !e.record.state.is_terminal())
            .count()
    }

    fn insert_job(&mut self, project_dir: PathBuf, entry: TrackedMediaJobEntry) {
        if !self.by_project.contains_key(&project_dir)
            && self.by_project.len() >= MAX_TRACKED_PROJECTS
            && let Some(evict_key) = self
                .by_project
                .iter()
                .filter(|(_, jobs)| jobs.iter().all(|e| e.record.state.is_terminal()))
                .min_by_key(|(_, jobs)| {
                    jobs.last()
                        .map(|j| j.record.updated_at.as_str())
                        .unwrap_or("")
                })
                .map(|(k, _)| k.clone())
        {
            let _ = self.by_project.remove(&evict_key);
        }

        let jobs = self.by_project.entry(project_dir).or_default();
        if jobs.len() >= MAX_TRACKED_JOBS_PER_PROJECT {
            if let Some(evict_idx) = jobs.iter().position(|e| e.record.state.is_terminal()) {
                let _ = jobs.remove(evict_idx);
            } else if !jobs.is_empty() {
                let _ = jobs.remove(0);
            }
        }
        jobs.push(entry);
    }

    fn find(&self, project_dir: &Path, job_id: &str) -> Option<&TrackedMediaJobEntry> {
        self.by_project
            .get(project_dir)?
            .iter()
            .find(|e| e.record.job_id.as_str() == job_id)
    }

    fn find_mut(&mut self, project_dir: &Path, job_id: &str) -> Option<&mut TrackedMediaJobEntry> {
        self.by_project
            .get_mut(project_dir)?
            .iter_mut()
            .find(|e| e.record.job_id.as_str() == job_id)
    }
}

/// Additional execution context for typed `image_gen` Media Tool jobs.
#[derive(Debug, Clone, Default)]
pub(crate) struct ImageGenJobOptions {
    pub placement: Option<ImageGenPlacement>,
    pub reference_paths: Vec<PathBuf>,
    pub turn_context: Option<TurnSnapshotContext>,
}

/// Manages asynchronous, tracked Media Tool jobs (`Subprocess` and `HttpAsync`) for `zondad`,
/// streaming progress and terminal events over WebSocket and committing imported Smart Media
/// plus sanitized provenance atomically through `zonda-engine`.
pub struct MediaJobManager {
    store: Arc<StdMutex<MediaJobStore>>,
    worker_permits: Arc<Semaphore>,
    cache_mask_decode_permits: Arc<Semaphore>,
    next_job_id: AtomicU64,
    ws_sequence: Arc<AtomicU64>,
}

impl Default for MediaJobManager {
    fn default() -> Self {
        Self::new()
    }
}

/// Validated parameters carried by a tracked asynchronous `audio_synth` Media Job.
pub(crate) struct AudioSynthJobSpec {
    pub(crate) request: AudioSynthRequest,
    pub(crate) source_copy_doc_path: Option<String>,
    pub(crate) turn_context: Option<TurnSnapshotContext>,
}

struct AudioSynthCompletion {
    spec: AudioSynthJobSpec,
    tx: oneshot::Sender<Result<AudioSynthResponse, DaemonError>>,
}

/// Target layer coordinates resolved for `matte_segment` layer-apply modes.
#[derive(Debug, Clone)]
pub(crate) struct MatteLayerTarget {
    pub composition_id: String,
    pub page_id: String,
    pub layer_id: String,
}

/// Post-execution plan for a `matte_segment` Media Job: provenance linking, optional atomic
/// layer mutation (`ReplaceLayerAsset` / `AddLayerAbove`), turn snapshot correlation, and
/// completion notification for awaiting MCP callers.
pub(crate) struct MatteSegmentJobPlan {
    pub source_asset_id: String,
    pub apply_mode: MatteApplyMode,
    pub layer_target: Option<MatteLayerTarget>,
    pub turn_context: Option<TurnSnapshotContext>,
    pub completion_tx: Option<oneshot::Sender<Result<MatteSegmentResult, DaemonError>>>,
}

impl MediaJobManager {
    pub fn new() -> Self {
        Self {
            store: Arc::new(StdMutex::new(MediaJobStore::default())),
            worker_permits: Arc::new(Semaphore::new(MAX_ACTIVE_MEDIA_JOBS)),
            cache_mask_decode_permits: Arc::new(Semaphore::new(MAX_CONCURRENT_CACHE_MASK_DECODES)),
            next_job_id: AtomicU64::new(1),
            ws_sequence: Arc::new(AtomicU64::new(1)),
        }
    }

    /// Acquires a bounded pre-admission permit before decoding a caller-supplied `CacheMaskPath`
    /// PNG in `spawn_blocking`. Rejects immediately if active media jobs are already at
    /// `MAX_ACTIVE_MEDIA_JOBS` or if `MAX_CONCURRENT_CACHE_MASK_DECODES` decodes are already in
    /// flight.
    pub fn try_acquire_cache_mask_decode_permit(&self) -> Result<OwnedSemaphorePermit, DaemonError> {
        {
            let store = lock_store(&self.store);
            if store.active_job_count() >= MAX_ACTIVE_MEDIA_JOBS {
                return Err(DaemonError::TooManyActiveMediaJobs {
                    limit: MAX_ACTIVE_MEDIA_JOBS,
                });
            }
        }
        Arc::clone(&self.cache_mask_decode_permits)
            .try_acquire_owned()
            .map_err(|_| DaemonError::CacheMaskDecodeBusy {
                limit: MAX_CONCURRENT_CACHE_MASK_DECODES,
            })
    }

    /// Acquires a bounded pre-admission `CacheMaskPath` decode permit and runs `f` inside
    /// `tokio::task::spawn_blocking`, transferring permit ownership into the blocking closure so
    /// client disconnect or future cancellation cannot release the permit before `f` finishes and
    /// drops its decoded buffers.
    pub async fn run_with_cache_mask_decode_permit<F, T>(&self, f: F) -> Result<T, DaemonError>
    where
        F: FnOnce() -> Result<T, DaemonError> + Send + 'static,
        T: Send + 'static,
    {
        let permit = self.try_acquire_cache_mask_decode_permit()?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            f()
        })
        .await
        .map_err(|err| DaemonError::Transport {
            reason: format!("inpaint pre-flight image probe task failed: {err}"),
        })?
    }

    /// Validates a Media Tool job start request, registers a `Queued` job, broadcasts its initial
    /// WebSocket event, and spawns the background execution + Smart Media import worker.
    pub(crate) fn start_job(
        &self,
        state: AppState,
        canonical_dir: PathBuf,
        cfg_dir: PathBuf,
        tool: MediaToolManifest,
        req: &MediaJobStartRequest,
        input_media_path: Option<PathBuf>,
    ) -> Result<MediaJobResponse, DaemonError> {
        validate_generic_start_request(&tool, req, state.http_policy)?;
        let params = req.params.clone();
        let (resp, _completion_rx) = self.start_job_internal(
            state,
            canonical_dir,
            cfg_dir,
            MediaJobExecutionSpec {
                tool,
                template_params: params.clone(),
                provenance_params: params,
                input_media_id: req.media_id.clone(),
                input_media_path,
                reference_paths: Vec::new(),
                placement: None,
                matte_plan: None,
                audio_synth: None,
                video_gen: None,
                inpaint_ctx: None,
                turn_context: None,
            },
        )?;
        Ok(resp)
    }

    /// Starts a tracked asynchronous `inpaint_edit` Media Job (Magic Erase or Generative Fill),
    /// rasterizing/materializing the mask off-lock in the background worker and committing
    /// imported Smart Media, provenance, and optional undoable Image Layer updates atomically.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn start_job_with_inpaint(
        &self,
        state: AppState,
        canonical_dir: PathBuf,
        cfg_dir: PathBuf,
        tool: MediaToolManifest,
        params: BTreeMap<String, Value>,
        input_media_path: Option<PathBuf>,
        inpaint_ctx: Option<InpaintJobContext>,
    ) -> Result<MediaJobResponse, DaemonError> {
        let turn_context = inpaint_ctx
            .as_ref()
            .and_then(|inp| inp.turn_context.clone());
        let input_media_id = inpaint_ctx.as_ref().map(|inp| inp.source_asset_id.clone());
        let (resp, _completion_rx) = self.start_job_internal(
            state,
            canonical_dir,
            cfg_dir,
            MediaJobExecutionSpec {
                tool,
                template_params: params.clone(),
                provenance_params: params,
                input_media_id,
                input_media_path,
                reference_paths: Vec::new(),
                placement: None,
                matte_plan: None,
                audio_synth: None,
                video_gen: None,
                inpaint_ctx,
                turn_context,
            },
        )?;
        Ok(resp)
    }

    /// Validates a typed `video_gen` Media Job start request, registers a `Queued` job,
    /// broadcasts its initial WebSocket event, and spawns the background execution + video probe
    /// + Smart Media import + optional atomic Timeline placement worker.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn start_video_gen_job(
        &self,
        state: AppState,
        canonical_dir: PathBuf,
        cfg_dir: PathBuf,
        tool: MediaToolManifest,
        request: VideoGenRequest,
        reference_image_path: Option<PathBuf>,
        end_frame_path: Option<PathBuf>,
        turn_context: Option<TurnSnapshotContext>,
    ) -> Result<MediaJobResponse, DaemonError> {
        validate_video_gen_manifest(&tool, state.http_policy)?;
        request.validate()?;

        // Build template parameters for HttpAsync body_template & Subprocess args_template.
        // Host-resolved reference paths are carried separately in `VideoGenJobOptions` so
        // untrusted caller `params` can never supply reserved path placeholders.
        let mut template_params: BTreeMap<String, Value> = BTreeMap::new();
        template_params.insert("prompt".to_string(), Value::String(request.prompt.clone()));
        if let Some(ref ar) = request.aspect_ratio {
            template_params.insert("aspect_ratio".to_string(), Value::String(ar.clone()));
        }
        if let Some(secs) = request.duration_secs {
            template_params.insert("duration_secs".to_string(), Value::String(secs.to_string()));
        }
        if let Some(seed) = request.seed {
            template_params.insert("seed".to_string(), Value::String(seed.to_string()));
        }

        // Build portable, sanitized provenance parameters (asset IDs, never raw local paths).
        let mut provenance_params: BTreeMap<String, Value> = BTreeMap::new();
        provenance_params.insert("prompt".to_string(), Value::String(request.prompt.clone()));
        if let Some(ref id) = request.reference_image_asset_id {
            provenance_params.insert(
                "reference_image_asset_id".to_string(),
                Value::String(id.clone()),
            );
        }
        if let Some(ref id) = request.end_frame_asset_id {
            provenance_params.insert("end_frame_asset_id".to_string(), Value::String(id.clone()));
        }
        if let Some(ref ar) = request.aspect_ratio {
            provenance_params.insert("aspect_ratio".to_string(), Value::String(ar.clone()));
        }
        if let Some(secs) = request.duration_secs {
            provenance_params.insert("duration_secs".to_string(), Value::Number(secs.into()));
        }
        if let Some(seed) = request.seed {
            provenance_params.insert("seed".to_string(), Value::Number(seed.into()));
        }

        let input_media_path = reference_image_path.clone();
        let video_opts = VideoGenJobOptions {
            request,
            reference_image_path,
            end_frame_path,
        };

        let (resp, _completion_rx) = self.start_job_internal(
            state,
            canonical_dir,
            cfg_dir,
            MediaJobExecutionSpec {
                tool,
                template_params,
                provenance_params,
                input_media_id: None,
                input_media_path,
                reference_paths: Vec::new(),
                placement: None,
                matte_plan: None,
                audio_synth: None,
                video_gen: Some(video_opts),
                inpaint_ctx: None,
                turn_context,
            },
        )?;
        Ok(resp)
    }

    /// Starts a tracked asynchronous `audio_synth` Media Job and returns both its initial
    /// [`MediaJobResponse`] and a one-shot completion receiver yielding [`AudioSynthResponse`].
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn start_audio_synth_job(
        &self,
        state: AppState,
        canonical_dir: PathBuf,
        cfg_dir: PathBuf,
        tool: MediaToolManifest,
        params: BTreeMap<String, Value>,
        spec: AudioSynthJobSpec,
    ) -> Result<
        (
            MediaJobResponse,
            oneshot::Receiver<Result<AudioSynthResponse, DaemonError>>,
        ),
        DaemonError,
    > {
        let (tx, rx) = oneshot::channel();
        let turn_context = spec.turn_context.clone();
        let (resp, _image_rx) = self.start_job_internal(
            state,
            canonical_dir,
            cfg_dir,
            MediaJobExecutionSpec {
                tool,
                template_params: params.clone(),
                provenance_params: params,
                input_media_id: None,
                input_media_path: None,
                reference_paths: Vec::new(),
                placement: None,
                matte_plan: None,
                audio_synth: Some(AudioSynthCompletion { spec, tx }),
                video_gen: None,
                inpaint_ctx: None,
                turn_context,
            },
        )?;
        Ok((resp, rx))
    }

    /// Starts a tracked asynchronous `matte_segment` Media Job with RGBA PNG validation,
    /// `source_asset_id` provenance, and optional atomic layer swap/placement, returning both the
    /// initial [`MediaJobResponse`] and a completion receiver yielding [`MatteSegmentResult`].
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn start_matte_segment_job(
        &self,
        state: AppState,
        canonical_dir: PathBuf,
        cfg_dir: PathBuf,
        tool: MediaToolManifest,
        params: BTreeMap<String, Value>,
        source_asset_id: String,
        input_media_path: PathBuf,
        apply_mode: MatteApplyMode,
        layer_target: Option<MatteLayerTarget>,
        turn_context: Option<TurnSnapshotContext>,
    ) -> Result<
        (
            MediaJobResponse,
            oneshot::Receiver<Result<MatteSegmentResult, DaemonError>>,
        ),
        DaemonError,
    > {
        let (matte_tx, matte_rx) = oneshot::channel();
        let plan = MatteSegmentJobPlan {
            source_asset_id: source_asset_id.clone(),
            apply_mode,
            layer_target,
            turn_context: turn_context.clone(),
            completion_tx: Some(matte_tx),
        };
        let (resp, _image_rx) = self.start_job_internal(
            state,
            canonical_dir,
            cfg_dir,
            MediaJobExecutionSpec {
                tool,
                template_params: params.clone(),
                provenance_params: params,
                input_media_id: Some(source_asset_id),
                input_media_path: Some(input_media_path),
                reference_paths: Vec::new(),
                placement: None,
                matte_plan: Some(plan),
                audio_synth: None,
                video_gen: None,
                inpaint_ctx: None,
                turn_context,
            },
        )?;
        Ok((resp, matte_rx))
    }

    /// Validates a typed `image_gen` request, registers a `Queued` job, broadcasts its initial
    /// WebSocket event, and spawns the background worker with optional atomic Layer placement and
    /// a completion receiver returning the structured [`ImageGenResult`].
    pub(crate) fn start_image_gen_job(
        &self,
        state: AppState,
        canonical_dir: PathBuf,
        cfg_dir: PathBuf,
        tool: MediaToolManifest,
        request: &ImageGenRequest,
        options: ImageGenJobOptions,
    ) -> Result<
        (
            MediaJobResponse,
            oneshot::Receiver<Result<ImageGenResult, DaemonError>>,
        ),
        DaemonError,
    > {
        request.validate()?;
        if tool.kind != MediaToolKind::ImageGen {
            return Err(DaemonError::InvalidMediaToolRequest {
                reason: "selected Media Tool does not implement the image_gen capability",
            });
        }

        let (template_params, provenance_params) = build_image_gen_param_maps(request);
        let input_media_path = options.reference_paths.first().cloned();

        self.start_job_internal(
            state,
            canonical_dir,
            cfg_dir,
            MediaJobExecutionSpec {
                tool,
                template_params,
                provenance_params,
                input_media_id: None,
                input_media_path,
                reference_paths: options.reference_paths,
                placement: options.placement,
                matte_plan: None,
                audio_synth: None,
                video_gen: None,
                inpaint_ctx: None,
                turn_context: options.turn_context,
            },
        )
    }

    fn start_job_internal(
        &self,
        state: AppState,
        canonical_dir: PathBuf,
        cfg_dir: PathBuf,
        spec: MediaJobExecutionSpec,
    ) -> Result<
        (
            MediaJobResponse,
            oneshot::Receiver<Result<ImageGenResult, DaemonError>>,
        ),
        DaemonError,
    > {
        let http_policy = state.http_policy;
        spec.tool.validate_with_policy(http_policy)?;

        let permit = Arc::clone(&self.worker_permits)
            .try_acquire_owned()
            .map_err(|_| DaemonError::TooManyActiveMediaJobs {
                limit: MAX_ACTIVE_MEDIA_JOBS,
            })?;

        let now = now_rfc3339();
        let project_dir_str = canonical_dir.to_string_lossy().into_owned();
        let job_num = self.next_job_id.fetch_add(1, Ordering::Relaxed);
        let job_id = MediaJobId(format!("media-job-{job_num}"));
        let record = MediaJobRecord {
            job_id: job_id.clone(),
            project_dir: project_dir_str.clone(),
            tool_id: spec.tool.id.clone(),
            tool_kind: spec.tool.kind,
            backend_kind: spec.tool.backend_kind(),
            state: MediaJobState::Queued,
            created_at: now.clone(),
            updated_at: now,
        };

        let (cancel_tx, cancel_rx) = watch::channel(false);
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let cancel_flag_bg = Arc::clone(&cancel_flag);
        let (completion_tx, completion_rx) = oneshot::channel();

        let store_bg = Arc::clone(&self.store);
        let ws_seq_bg = Arc::clone(&self.ws_sequence);
        let ws_tx_bg = state.ws_tx.clone();
        let ws_tx_initial = state.ws_tx.clone();
        let dir_bg = canonical_dir.clone();
        let job_id_bg = job_id;

        {
            let mut store = lock_store(&self.store);
            if store.active_job_count() >= MAX_ACTIVE_MEDIA_JOBS {
                return Err(DaemonError::TooManyActiveMediaJobs {
                    limit: MAX_ACTIVE_MEDIA_JOBS,
                });
            }

            let handle = tokio::spawn(async move {
                let _permit = permit;
                let ctx = MediaJobRunContext {
                    state,
                    store: store_bg,
                    ws_tx: ws_tx_bg,
                    ws_sequence: ws_seq_bg,
                    canonical_dir: dir_bg,
                    cfg_dir,
                    job_id: job_id_bg,
                    cancel_rx,
                    cancel_flag: cancel_flag_bg,
                };
                run_media_job_worker(ctx, spec, completion_tx).await;
            });

            store.insert_job(
                canonical_dir,
                TrackedMediaJobEntry {
                    record: record.clone(),
                    video_result: None,
                    cancel_tx,
                    cancel_flag,
                    task_handle: Some(handle),
                },
            );
            emit_media_job_ws(&ws_tx_initial, &self.ws_sequence, &record);
        }

        Ok((
            MediaJobResponse {
                project_dir: project_dir_str,
                job: record,
                video_result: None,
            },
            completion_rx,
        ))
    }

    /// Lists all tracked Media Jobs for `canonical_dir` in reverse chronological order (newest first).
    pub fn list_jobs(&self, canonical_dir: &Path) -> MediaJobListResponse {
        let store = lock_store(&self.store);
        let mut jobs: Vec<MediaJobRecord> = store
            .by_project
            .get(canonical_dir)
            .map(|entries| entries.iter().map(|e| e.record.clone()).collect())
            .unwrap_or_default();
        jobs.reverse();
        MediaJobListResponse {
            project_dir: canonical_dir.to_string_lossy().into_owned(),
            jobs,
        }
    }

    /// Fetches a single tracked Media Job by `job_id` for `canonical_dir`.
    pub fn get_job(
        &self,
        canonical_dir: &Path,
        job_id: &str,
    ) -> Result<MediaJobResponse, DaemonError> {
        validate_media_job_id(job_id)?;
        let store = lock_store(&self.store);
        let entry = store
            .find(canonical_dir, job_id)
            .ok_or_else(|| DaemonError::MediaJobNotFound {
                job_id: job_id.to_string(),
            })?;
        Ok(MediaJobResponse {
            project_dir: canonical_dir.to_string_lossy().into_owned(),
            job: entry.record.clone(),
            video_result: entry.video_result.clone(),
        })
    }

    /// Cancels an active (`Queued` or `Running`) Media Job, immediately cancelling queued jobs
    /// and waking running workers to kill subprocesses or abort HTTP polling.
    pub fn cancel_job(
        &self,
        canonical_dir: &Path,
        job_id: &str,
        ws_tx: &broadcast::Sender<WsServerMessage>,
    ) -> Result<MediaJobCancelResponse, DaemonError> {
        validate_media_job_id(job_id)?;

        let (cancelled, record) = {
            let mut store = lock_store(&self.store);
            let entry = store
                .find_mut(canonical_dir, job_id)
                .ok_or_else(|| DaemonError::MediaJobNotFound {
                    job_id: job_id.to_string(),
                })?;

            if entry.record.state.is_terminal() {
                (false, entry.record.clone())
            } else {
                entry.cancel_flag.store(true, Ordering::Release);
                let _ = entry.cancel_tx.send(true);
                if matches!(entry.record.state, MediaJobState::Queued) {
                    if let Some(handle) = entry.task_handle.take() {
                        handle.abort();
                    }
                    entry.record.state = MediaJobState::Cancelled;
                    entry.record.updated_at = now_rfc3339();
                    emit_media_job_ws(ws_tx, &self.ws_sequence, &entry.record);
                    (true, entry.record.clone())
                } else {
                    (true, entry.record.clone())
                }
            }
        };

        Ok(MediaJobCancelResponse {
            project_dir: canonical_dir.to_string_lossy().into_owned(),
            job_id: job_id.to_string(),
            cancelled,
            job: record,
        })
    }

    /// Returns `true` if `canonical_dir` currently has any active (`Queued` or `Running`) media job.
    pub fn has_active_job_for_project(&self, canonical_dir: &Path) -> bool {
        let store = lock_store(&self.store);
        store
            .by_project
            .get(canonical_dir)
            .is_some_and(|entries| entries.iter().any(|e| !e.record.state.is_terminal()))
    }

    /// Removes terminal tracked media job records for a project that has been moved to trash.
    pub fn clear_terminal_jobs_for_project(&self, canonical_dir: &Path) {
        let mut store = lock_store(&self.store);
        if let Some(entries) = store.by_project.get_mut(canonical_dir) {
            entries.retain(|e| !e.record.state.is_terminal());
            if entries.is_empty() {
                let _ = store.by_project.remove(canonical_dir);
            }
        }
    }

    /// Cancels all active Media Jobs during graceful daemon shutdown.
    pub fn cancel_all(&self) {
        let mut store = lock_store(&self.store);
        let now = now_rfc3339();
        for entry in store.by_project.values_mut().flatten() {
            if entry.record.state.is_terminal() {
                continue;
            }
            entry.cancel_flag.store(true, Ordering::Release);
            let _ = entry.cancel_tx.send(true);
            if matches!(entry.record.state, MediaJobState::Queued) {
                if let Some(handle) = entry.task_handle.take() {
                    handle.abort();
                }
                entry.record.state = MediaJobState::Cancelled;
                entry.record.updated_at = now.clone();
            }
        }
    }
}

struct MediaJobRunContext {
    state: AppState,
    store: Arc<StdMutex<MediaJobStore>>,
    ws_tx: broadcast::Sender<WsServerMessage>,
    ws_sequence: Arc<AtomicU64>,
    canonical_dir: PathBuf,
    cfg_dir: PathBuf,
    job_id: MediaJobId,
    cancel_rx: watch::Receiver<bool>,
    cancel_flag: Arc<AtomicBool>,
}

fn update_running_progress(
    store: &Arc<StdMutex<MediaJobStore>>,
    ws_tx: &broadcast::Sender<WsServerMessage>,
    ws_sequence: &Arc<AtomicU64>,
    canonical_dir: &Path,
    job_id: &str,
    progress: f32,
) -> bool {
    let clamped = if progress.is_finite() {
        progress.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let mut store = lock_store(store);
    let Some(entry) = store.find_mut(canonical_dir, job_id) else {
        return false;
    };
    if entry.record.state.is_terminal() {
        return false;
    }
    if let MediaJobState::Running { progress: prev } = entry.record.state
        && clamped < prev
    {
        return true;
    }
    entry.record.state = MediaJobState::Running { progress: clamped };
    entry.record.updated_at = now_rfc3339();
    emit_media_job_ws(ws_tx, ws_sequence, &entry.record);
    true
}

impl MediaJobRunContext {
    fn is_cancelled(&self) -> bool {
        *self.cancel_rx.borrow()
    }

    fn cancel_watcher(&self) -> watch::Receiver<bool> {
        self.cancel_rx.clone()
    }

    /// Transitions the job into `Running` (or updates progress) atomically under the job store
    /// lock. Returns `false` if the job was already cancelled, removed, or otherwise terminal.
    fn set_running(&self, progress: f32) -> bool {
        if self.is_cancelled() {
            return false;
        }
        update_running_progress(
            &self.store,
            &self.ws_tx,
            &self.ws_sequence,
            &self.canonical_dir,
            self.job_id.as_str(),
            progress,
        )
    }

    fn finish_terminal(&self, state: MediaJobState) {
        self.finish_terminal_with_video_result(state, None);
    }

    fn finish_terminal_with_video_result(
        &self,
        state: MediaJobState,
        video_result: Option<VideoGenResult>,
    ) {
        let mut store = lock_store(&self.store);
        let Some(entry) = store.find_mut(&self.canonical_dir, self.job_id.as_str()) else {
            return;
        };
        if entry.record.state.is_terminal() {
            return;
        }
        entry.record.state = state;
        entry.video_result = video_result;
        entry.record.updated_at = now_rfc3339();
        emit_media_job_ws(&self.ws_tx, &self.ws_sequence, &entry.record);
    }
}

enum ExecutionOutcome {
    Artifact(TempArtifactGuard),
    Cancelled,
}

struct TempArtifactGuard {
    path: PathBuf,
}

impl TempArtifactGuard {
    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempArtifactGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn effective_max_artifact_bytes(tool_kind: MediaToolKind, configured_limit: usize) -> usize {
    match tool_kind {
        MediaToolKind::ImageGen | MediaToolKind::MatteSegment => {
            configured_limit.min(MAX_COPY_IMPORT_BYTES as usize)
        }
        MediaToolKind::Transcribe
        | MediaToolKind::AudioSynth
        | MediaToolKind::VideoGen
        | MediaToolKind::InpaintEdit => configured_limit,
    }
}

/// Transitions the job to its terminal state in `MediaJobStore` (and emits WS event) BEFORE
/// waking any awaiting MCP caller so subsequent `media_job_status` / `delete_project` calls
/// always observe the terminal state consistently.
#[allow(clippy::too_many_arguments)]
fn finish_job_terminal_err(
    ctx: &MediaJobRunContext,
    matte_plan: &mut Option<MatteSegmentJobPlan>,
    audio_synth: &mut Option<AudioSynthCompletion>,
    completion_tx: oneshot::Sender<Result<ImageGenResult, DaemonError>>,
    state: MediaJobState,
    image_err: DaemonError,
    matte_err: DaemonError,
    audio_err: DaemonError,
) {
    ctx.finish_terminal(state);
    if let Some(plan) = matte_plan.as_mut()
        && let Some(tx) = plan.completion_tx.take()
    {
        let _ = tx.send(Err(matte_err));
    }
    if let Some(completion) = audio_synth.take() {
        let _ = completion.tx.send(Err(audio_err));
    }
    let _ = completion_tx.send(Err(image_err));
}

struct MediaJobExecutionSpec {
    tool: MediaToolManifest,
    template_params: BTreeMap<String, Value>,
    provenance_params: BTreeMap<String, Value>,
    input_media_id: Option<String>,
    input_media_path: Option<PathBuf>,
    reference_paths: Vec<PathBuf>,
    placement: Option<ImageGenPlacement>,
    matte_plan: Option<MatteSegmentJobPlan>,
    audio_synth: Option<AudioSynthCompletion>,
    video_gen: Option<VideoGenJobOptions>,
    inpaint_ctx: Option<InpaintJobContext>,
    turn_context: Option<TurnSnapshotContext>,
}

struct CommittedMediaArtifact {
    image_gen: ImageGenResult,
    matte: Option<MatteSegmentResult>,
    video_gen: Option<VideoGenResult>,
}

async fn run_media_job_worker(
    ctx: MediaJobRunContext,
    mut spec: MediaJobExecutionSpec,
    completion_tx: oneshot::Sender<Result<ImageGenResult, DaemonError>>,
) {
    let cancelled_matte_err = || DaemonError::Transport {
        reason: "media job was cancelled".to_string(),
    };
    let cancelled_image_err = || DaemonError::InvalidMediaToolRequest {
        reason: "media job was cancelled",
    };
    let cancelled_audio_err = || DaemonError::Transport {
        reason: "audio_synth job was cancelled".to_string(),
    };

    if ctx.is_cancelled() {
        finish_job_terminal_err(
            &ctx,
            &mut spec.matte_plan,
            &mut spec.audio_synth,
            completion_tx,
            MediaJobState::Cancelled,
            cancelled_image_err(),
            cancelled_matte_err(),
            cancelled_audio_err(),
        );
        return;
    }

    let secret_store = match UserSecretStore::load_from_config_dir(&ctx.cfg_dir) {
        Ok(store) => store,
        Err(err) => {
            let reason = err.to_string();
            let audio_err = DaemonError::Transport {
                reason: reason.clone(),
            };
            finish_job_terminal_err(
                &ctx,
                &mut spec.matte_plan,
                &mut spec.audio_synth,
                completion_tx,
                MediaJobState::Failed {
                    reason: reason.clone(),
                },
                DaemonError::Transport {
                    reason: reason.clone(),
                },
                err,
                audio_err,
            );
            return;
        }
    };
    let mut redactions = secret_store.all_secret_values_for_redaction();

    if !ctx.set_running(0.0) {
        finish_job_terminal_err(
            &ctx,
            &mut spec.matte_plan,
            &mut spec.audio_synth,
            completion_tx,
            MediaJobState::Cancelled,
            cancelled_image_err(),
            cancelled_matte_err(),
            cancelled_audio_err(),
        );
        return;
    }

    // Materialize inpaint mask strictly inside the background worker (after `registry_lock` is
    // released and `worker_permits` is acquired) so heavy brush/rect rasterization cannot stall
    // daemon-wide project operations and aborts promptly when `cancel_flag` is set.
    let mask_guard: Option<TempInpaintMaskGuard> = if let Some(ref mut inp) = spec.inpaint_ctx {
        let mask_clone = inp.mask.clone();
        let prefetched = inp.prefetched_cache_mask_bytes.take();
        let width = inp.source_width;
        let height = inp.source_height;
        let dir_for_mask = ctx.canonical_dir.clone();
        let cancel_flag = Arc::clone(&ctx.cancel_flag);
        let mat_res = tokio::task::spawn_blocking(move || {
            materialize_inpaint_mask_temp_file(
                &mask_clone,
                prefetched,
                width,
                height,
                &dir_for_mask,
                &cancel_flag,
            )
        })
        .await
        .map_err(|err| DaemonError::Transport {
            reason: format!("inpaint mask rasterization task failed: {err}"),
        })
        .and_then(|inner| inner);
        match mat_res {
            Ok(guard) => {
                if ctx.is_cancelled() {
                    drop(guard);
                    finish_job_terminal_err(
                        &ctx,
                        &mut spec.matte_plan,
                        &mut spec.audio_synth,
                        completion_tx,
                        MediaJobState::Cancelled,
                        cancelled_image_err(),
                        cancelled_matte_err(),
                        cancelled_audio_err(),
                    );
                    return;
                }
                Some(guard)
            }
            Err(DaemonError::MediaJobCancelled) => {
                finish_job_terminal_err(
                    &ctx,
                    &mut spec.matte_plan,
                    &mut spec.audio_synth,
                    completion_tx,
                    MediaJobState::Cancelled,
                    cancelled_image_err(),
                    cancelled_matte_err(),
                    cancelled_audio_err(),
                );
                return;
            }
            Err(err) => {
                if ctx.is_cancelled() {
                    finish_job_terminal_err(
                        &ctx,
                        &mut spec.matte_plan,
                        &mut spec.audio_synth,
                        completion_tx,
                        MediaJobState::Cancelled,
                        cancelled_image_err(),
                        cancelled_matte_err(),
                        cancelled_audio_err(),
                    );
                } else {
                    let sanitized = redact_secrets_in_text(&err.to_string(), &redactions);
                    finish_job_terminal_err(
                        &ctx,
                        &mut spec.matte_plan,
                        &mut spec.audio_synth,
                        completion_tx,
                        MediaJobState::Failed {
                            reason: sanitized.clone(),
                        },
                        DaemonError::Transport {
                            reason: sanitized.clone(),
                        },
                        DaemonError::Transport {
                            reason: sanitized.clone(),
                        },
                        DaemonError::Transport { reason: sanitized },
                    );
                }
                return;
            }
        }
    } else {
        None
    };

    let backend = spec.tool.effective_backend();
    let backend_kind = backend.kind();
    let max_artifact_bytes = effective_max_artifact_bytes(
        spec.tool.kind,
        match &backend {
            MediaToolBackend::Subprocess(cfg) => cfg.max_output_bytes,
            MediaToolBackend::HttpAsync(cfg) => cfg.max_download_bytes,
        },
    );
    let video_ref_paths = ResolvedVideoRefPaths {
        reference_image_path: spec
            .video_gen
            .as_ref()
            .and_then(|v| v.reference_image_path.as_deref()),
        end_frame_path: spec
            .video_gen
            .as_ref()
            .and_then(|v| v.end_frame_path.as_deref()),
        input_image_path: spec.input_media_path.as_deref(),
        mask_path: mask_guard.as_ref().map(TempInpaintMaskGuard::path),
    };
    let exec_result = match backend {
        MediaToolBackend::Subprocess(mut cfg) => {
            cfg.max_output_bytes = max_artifact_bytes;
            execute_subprocess_job(
                &ctx,
                &spec,
                &cfg,
                mask_guard.as_ref().map(TempInpaintMaskGuard::path),
                &secret_store,
                &mut redactions,
            )
            .await
        }
        MediaToolBackend::HttpAsync(cfg) => {
            execute_http_async_job(
                &ctx,
                spec.tool.kind,
                &cfg,
                &spec.template_params,
                spec.input_media_path.as_deref(),
                video_ref_paths,
                &secret_store,
                &mut redactions,
            )
            .await
        }
    };

    let artifact_guard = match exec_result {
        Ok(ExecutionOutcome::Artifact(guard)) => guard,
        Ok(ExecutionOutcome::Cancelled) => {
            drop(mask_guard);
            finish_job_terminal_err(
                &ctx,
                &mut spec.matte_plan,
                &mut spec.audio_synth,
                completion_tx,
                MediaJobState::Cancelled,
                cancelled_image_err(),
                cancelled_matte_err(),
                cancelled_audio_err(),
            );
            return;
        }
        Err(err) => {
            drop(mask_guard);
            if ctx.is_cancelled() {
                finish_job_terminal_err(
                    &ctx,
                    &mut spec.matte_plan,
                    &mut spec.audio_synth,
                    completion_tx,
                    MediaJobState::Cancelled,
                    cancelled_image_err(),
                    cancelled_matte_err(),
                    cancelled_audio_err(),
                );
            } else {
                let sanitized = redact_secrets_in_text(&err.to_string(), &redactions);
                let audio_err = sanitize_audio_synth_error(err, sanitized.clone());
                finish_job_terminal_err(
                    &ctx,
                    &mut spec.matte_plan,
                    &mut spec.audio_synth,
                    completion_tx,
                    MediaJobState::Failed {
                        reason: sanitized.clone(),
                    },
                    DaemonError::Transport {
                        reason: sanitized.clone(),
                    },
                    DaemonError::Transport { reason: sanitized },
                    audio_err,
                );
            }
            return;
        }
    };

    if ctx.is_cancelled() {
        drop(artifact_guard);
        drop(mask_guard);
        finish_job_terminal_err(
            &ctx,
            &mut spec.matte_plan,
            &mut spec.audio_synth,
            completion_tx,
            MediaJobState::Cancelled,
            cancelled_image_err(),
            cancelled_matte_err(),
            cancelled_audio_err(),
        );
        return;
    }

    if spec.inpaint_ctx.is_some() {
        let out_path = artifact_guard.path().to_path_buf();
        let validation_res =
            tokio::task::spawn_blocking(move || validate_inpaint_output_image(&out_path))
                .await
                .map_err(|err| DaemonError::Transport {
                    reason: format!("inpaint output validation task failed: {err}"),
                })
                .and_then(|inner| inner);
        if let Err(err) = validation_res {
            drop(artifact_guard);
            drop(mask_guard);
            let sanitized = redact_secrets_in_text(&err.to_string(), &redactions);
            finish_job_terminal_err(
                &ctx,
                &mut spec.matte_plan,
                &mut spec.audio_synth,
                completion_tx,
                MediaJobState::Failed {
                    reason: sanitized.clone(),
                },
                DaemonError::Transport {
                    reason: sanitized.clone(),
                },
                DaemonError::Transport {
                    reason: sanitized.clone(),
                },
                DaemonError::Transport { reason: sanitized },
            );
            return;
        }
    }

    if let Some(completion) = spec.audio_synth.take() {
        match import_and_commit_audio_synth_artifact(
            &ctx,
            &spec.tool,
            backend_kind,
            &completion.spec,
            &redactions,
            artifact_guard.path(),
        )
        .await
        {
            Ok(resp) => {
                drop(artifact_guard);
                ctx.finish_terminal(MediaJobState::Succeeded {
                    asset_id: resp.result.asset_id.clone(),
                    relative_path: resp.result.relative_path.clone(),
                });
                let _ = completion.tx.send(Ok(resp));
            }
            Err(err) => {
                drop(artifact_guard);
                let sanitized = redact_secrets_in_text(&err.to_string(), &redactions);
                ctx.finish_terminal(MediaJobState::Failed {
                    reason: sanitized.clone(),
                });
                let _ = completion
                    .tx
                    .send(Err(sanitize_audio_synth_error(err, sanitized)));
            }
        }
        return;
    }

    // Fast-fail RGBA PNG validation (alpha channel + dimension + byte bounds + symlink/FIFO guard)
    // before touching `<project>/assets/`. The imported asset file is also re-validated after copy
    // to eliminate any subprocess TOCTOU race.
    if spec.tool.kind == MediaToolKind::MatteSegment {
        let validate_path = artifact_guard.path().to_path_buf();
        let max_bytes_u64 = max_artifact_bytes as u64;
        let validation_res = tokio::task::spawn_blocking(move || {
            validate_rgba_png_file(&validate_path, max_bytes_u64)
        })
        .await
        .map_err(|err| DaemonError::Transport {
            reason: format!("RGBA PNG validation task failed: {err}"),
        })
        .and_then(|res| res.map_err(DaemonError::Render));

        if let Err(err) = validation_res {
            drop(artifact_guard);
            let sanitized = redact_secrets_in_text(&err.to_string(), &redactions);
            finish_job_terminal_err(
                &ctx,
                &mut spec.matte_plan,
                &mut spec.audio_synth,
                completion_tx,
                MediaJobState::Failed {
                    reason: sanitized.clone(),
                },
                DaemonError::Transport {
                    reason: sanitized.clone(),
                },
                DaemonError::Transport {
                    reason: sanitized.clone(),
                },
                DaemonError::Transport { reason: sanitized },
            );
            return;
        }
    }

    match import_and_commit_generated_artifact(
        &ctx,
        &spec,
        backend_kind,
        max_artifact_bytes,
        &redactions,
        artifact_guard.path(),
    )
    .await
    {
        Ok(committed) => {
            drop(artifact_guard);
            drop(mask_guard);
            let asset_id = committed.image_gen.asset_id.clone();
            let relative_path = committed.image_gen.relative_path.clone();
            ctx.finish_terminal_with_video_result(
                MediaJobState::Succeeded {
                    asset_id,
                    relative_path,
                },
                committed.video_gen,
            );
            if let Some(matte_res) = committed.matte
                && let Some(plan) = spec.matte_plan.as_mut()
                && let Some(tx) = plan.completion_tx.take()
            {
                let _ = tx.send(Ok(matte_res));
            }
            let _ = completion_tx.send(Ok(committed.image_gen));
        }
        Err(err) => {
            drop(artifact_guard);
            drop(mask_guard);
            let sanitized = redact_secrets_in_text(&err.to_string(), &redactions);
            finish_job_terminal_err(
                &ctx,
                &mut spec.matte_plan,
                &mut spec.audio_synth,
                completion_tx,
                MediaJobState::Failed {
                    reason: sanitized.clone(),
                },
                DaemonError::Transport {
                    reason: sanitized.clone(),
                },
                DaemonError::Transport {
                    reason: sanitized.clone(),
                },
                DaemonError::Transport { reason: sanitized },
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn execute_subprocess_job(
    ctx: &MediaJobRunContext,
    spec: &MediaJobExecutionSpec,
    cfg: &SubprocessBackendConfig,
    mask_path: Option<&Path>,
    secret_store: &UserSecretStore,
    redactions: &mut Vec<String>,
) -> Result<ExecutionOutcome, DaemonError> {
    if ctx.is_cancelled() {
        return Ok(ExecutionOutcome::Cancelled);
    }

    let tool_id = spec.tool.id.as_str();
    let tool_kind = spec.tool.kind;
    let default_ext = match tool_kind {
        MediaToolKind::AudioSynth => "wav",
        MediaToolKind::MatteSegment => "png",
        _ => "bin",
    };
    let ext = cfg.output_extension.as_deref().unwrap_or(default_ext);
    let artifact_guard = allocate_temp_artifact_path(&ctx.canonical_dir, ext)?;
    let uses_output_file = cfg
        .args_template
        .iter()
        .any(|a| a.contains("{output_path}") || a.contains("{output_prefix}"));
    let uses_text_file = cfg
        .args_template
        .iter()
        .any(|a| a.contains("{text_file_path}"));

    let text_file_guard = if uses_text_file {
        let text_value = spec
            .template_params
            .get("text")
            .and_then(Value::as_str)
            .ok_or(DaemonError::InvalidMediaToolRequest {
                reason: "tool args_template requires {text_file_path} but no text parameter was provided",
            })?;
        if text_value.len() > MAX_AUDIO_SYNTH_TEXT_BYTES || text_value.contains('\0') {
            return Err(DaemonError::InvalidMediaToolRequest {
                reason: "text parameter for {text_file_path} exceeds bounds or contains NUL",
            });
        }
        let guard = allocate_temp_artifact_path(&ctx.canonical_dir, "txt")?;
        let text_owned = text_value.to_string();
        let text_path = guard.path().to_path_buf();
        tokio::task::spawn_blocking(move || {
            fs::write(&text_path, text_owned.as_bytes()).map_err(|source| DaemonError::Io {
                path: text_path,
                source,
            })
        })
        .await
        .map_err(|err| DaemonError::Transport {
            reason: format!("failed to write temporary text input file: {err}"),
        })??;
        Some(guard)
    } else {
        None
    };

    // For MatteSegment and InpaintEdit subprocesses, stage a read-only copy of the source image
    // inside `.zonda/cache/media_jobs/` so even a buggy or hostile external binary can never mutate
    // the user's live Smart Media asset on disk.
    let staged_input_guard: Option<TempArtifactGuard> = if matches!(
        tool_kind,
        MediaToolKind::MatteSegment | MediaToolKind::InpaintEdit
    ) && let Some(src_path) = spec.input_media_path.as_deref()
    {
        let src_ext = src_path
            .extension()
            .and_then(|e| e.to_str())
            .filter(|e| !e.is_empty() && e.bytes().all(|b| b.is_ascii_alphanumeric()))
            .unwrap_or("png");
        let staged = allocate_temp_artifact_path(&ctx.canonical_dir, src_ext)?;
        let src_owned = src_path.to_path_buf();
        let dst_owned = staged.path().to_path_buf();
        tokio::task::spawn_blocking(move || stage_readonly_input_copy(&src_owned, &dst_owned))
            .await
            .map_err(|err| DaemonError::Transport {
                reason: format!("staging read-only input copy failed: {err}"),
            })??;
        Some(staged)
    } else {
        None
    };
    let effective_input_path = staged_input_guard
        .as_ref()
        .map(TempArtifactGuard::path)
        .or(spec.input_media_path.as_deref());

    let video_ref_paths = ResolvedVideoRefPaths {
        reference_image_path: spec
            .video_gen
            .as_ref()
            .and_then(|v| v.reference_image_path.as_deref()),
        end_frame_path: spec
            .video_gen
            .as_ref()
            .and_then(|v| v.end_frame_path.as_deref()),
        input_image_path: effective_input_path,
        mask_path,
    };
    let argv = render_general_subprocess_argv_with_video_refs(
        &cfg.args_template,
        &spec.template_params,
        effective_input_path,
        text_file_guard.as_ref().map(TempArtifactGuard::path),
        &spec.reference_paths,
        video_ref_paths,
        artifact_guard.path(),
    )?;

    let mut resolved_env: Vec<(String, String)> = Vec::with_capacity(cfg.env.len());
    let mut env_lookup = |name: &str| env::var(name).ok();
    for (k, raw_val) in &cfg.env {
        let (resolved, secrets) =
            secret_store.resolve_template_tracking(raw_val, &mut env_lookup)?;
        push_unique_redactions(redactions, secrets);
        resolved_env.push((k.clone(), resolved));
    }

    if ctx.is_cancelled() {
        return Ok(ExecutionOutcome::Cancelled);
    }

    let mut cmd = Command::new(&cfg.binary);
    cmd.args(&argv)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for (k, v) in &resolved_env {
        cmd.env(k, v);
    }

    let mut child = cmd.spawn().map_err(|source| DaemonError::Io {
        path: PathBuf::from(&cfg.binary),
        source,
    })?;

    let mut stdout_pipe = child.stdout.take().ok_or_else(|| DaemonError::Transport {
        reason: format!("media tool `{tool_id}` stdout pipe unavailable"),
    })?;
    let mut stderr_pipe = child.stderr.take().ok_or_else(|| DaemonError::Transport {
        reason: format!("media tool `{tool_id}` stderr pipe unavailable"),
    })?;

    let store_progress = Arc::clone(&ctx.store);
    let ws_tx_progress = ctx.ws_tx.clone();
    let ws_seq_progress = Arc::clone(&ctx.ws_sequence);
    let dir_progress = ctx.canonical_dir.clone();
    let job_id_progress = ctx.job_id.clone();

    let stderr_task = tokio::spawn(async move {
        let mut chunk = [0u8; 4096];
        let mut line_buf = Vec::new();
        let mut line_truncated = false;
        let mut captured = Vec::new();

        let process_line = |raw_line: &[u8], captured: &mut Vec<u8>| {
            let line_str = String::from_utf8_lossy(raw_line);
            let trimmed = line_str.trim();
            if let Some(rest) = trimmed.strip_prefix("ZONDA_PROGRESS:")
                && let Ok(val) = rest.trim().parse::<f32>()
                && val.is_finite()
            {
                let _ = update_running_progress(
                    &store_progress,
                    &ws_tx_progress,
                    &ws_seq_progress,
                    &dir_progress,
                    job_id_progress.as_str(),
                    val,
                );
            } else if captured.len() < MAX_STDERR_CAPTURE_BYTES {
                let remaining = MAX_STDERR_CAPTURE_BYTES.saturating_sub(captured.len());
                if remaining > 0
                    && let Some(slice) = raw_line.get(..raw_line.len().min(remaining))
                {
                    captured.extend_from_slice(slice);
                }
                if captured.len() < MAX_STDERR_CAPTURE_BYTES {
                    captured.push(b'\n');
                }
            }
        };

        loop {
            match stderr_pipe.read(&mut chunk).await {
                Ok(0) => break,
                Ok(n) => {
                    let bytes = chunk.get(..n).unwrap_or(&[]);
                    for &b in bytes {
                        if b == b'\n' {
                            process_line(&line_buf, &mut captured);
                            line_buf.clear();
                            line_truncated = false;
                        } else if !line_truncated {
                            if line_buf.len() < MAX_STDERR_LINE_BYTES {
                                line_buf.push(b);
                            } else {
                                line_truncated = true;
                            }
                        }
                    }
                }
                Err(_) => break,
            }
        }
        if !line_buf.is_empty() {
            process_line(&line_buf, &mut captured);
        }
        String::from_utf8_lossy(&captured).trim().to_string()
    });

    let max_output_bytes = cfg.max_output_bytes;
    let tool_id_owned = tool_id.to_string();
    let binary_path = PathBuf::from(&cfg.binary);

    let read_stdout_fut = async {
        let mut stdout_buf = Vec::new();
        let mut chunk = [0u8; STDOUT_READ_CHUNK_BYTES];
        loop {
            let n = stdout_pipe
                .read(&mut chunk)
                .await
                .map_err(|source| DaemonError::Io {
                    path: binary_path.clone(),
                    source,
                })?;
            if n == 0 {
                break;
            }
            if uses_output_file {
                continue;
            }
            if stdout_buf.len().saturating_add(n) > max_output_bytes {
                return Err(DaemonError::MediaToolOutputTooLarge {
                    tool_id: tool_id_owned.clone(),
                    max_bytes: max_output_bytes,
                });
            }
            if let Some(slice) = chunk.get(..n) {
                stdout_buf.extend_from_slice(slice);
            }
        }
        Ok(stdout_buf)
    };

    let timeout_sleep = tokio::time::sleep(Duration::from_millis(cfg.timeout_ms));
    tokio::pin!(timeout_sleep);
    let mut cancel_rx = ctx.cancel_watcher();

    let wait_outcome = tokio::select! {
        biased;
        () = wait_for_cancel(&mut cancel_rx) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            stderr_task.abort();
            return Ok(ExecutionOutcome::Cancelled);
        }
        () = &mut timeout_sleep => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            stderr_task.abort();
            return Err(DaemonError::MediaToolTimeout {
                tool_id: tool_id.to_string(),
                timeout_ms: cfg.timeout_ms,
            });
        }
        res = async {
            let stdout_bytes = read_stdout_fut.await?;
            let status = child.wait().await.map_err(|source| DaemonError::Io {
                path: PathBuf::from(&cfg.binary),
                source,
            })?;
            Ok::<(Vec<u8>, std::process::ExitStatus), DaemonError>((stdout_bytes, status))
        } => res,
    };

    let (stdout_bytes, status) = match wait_outcome {
        Ok(pair) => pair,
        Err(err) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            stderr_task.abort();
            return Err(err);
        }
    };

    let stderr_text = stderr_task.await.unwrap_or_default();
    if ctx.is_cancelled() {
        return Ok(ExecutionOutcome::Cancelled);
    }
    if !status.success() {
        return Err(DaemonError::MediaToolFailed {
            tool_id: tool_id.to_string(),
            exit_code: status.code(),
            stderr: stderr_text,
        });
    }

    if uses_output_file {
        let out_path = artifact_guard.path().to_path_buf();
        let tid = tool_id.to_string();
        let verified_len = tokio::task::spawn_blocking(move || {
            verify_bounded_artifact_file(&out_path, &tid, max_output_bytes)
        })
        .await
        .map_err(|err| DaemonError::Transport {
            reason: format!("subprocess output verification task failed: {err}"),
        })??;
        if verified_len == 0 {
            return Err(DaemonError::InvalidMediaToolRequest {
                reason: "media tool produced an empty output artifact",
            });
        }
    } else {
        if stdout_bytes.is_empty() {
            return Err(DaemonError::InvalidMediaToolRequest {
                reason: "media tool produced empty stdout artifact",
            });
        }
        let out_path = artifact_guard.path().to_path_buf();
        tokio::task::spawn_blocking(move || {
            fs::write(&out_path, &stdout_bytes).map_err(|source| DaemonError::Io {
                path: out_path,
                source,
            })
        })
        .await
        .map_err(|err| DaemonError::Transport {
            reason: format!("write subprocess stdout artifact failed: {err}"),
        })??;
    }

    drop(text_file_guard);
    Ok(ExecutionOutcome::Artifact(artifact_guard))
}

#[allow(clippy::too_many_arguments)]
async fn execute_http_async_job(
    ctx: &MediaJobRunContext,
    tool_kind: MediaToolKind,
    cfg: &HttpAsyncBackendConfig,
    params: &BTreeMap<String, Value>,
    input_media_path: Option<&Path>,
    video_ref_paths: ResolvedVideoRefPaths<'_>,
    secret_store: &UserSecretStore,
    redactions: &mut Vec<String>,
) -> Result<ExecutionOutcome, DaemonError> {
    let mut env = HttpAsyncExecEnv {
        canonical_dir: &ctx.canonical_dir,
        http_policy: ctx.state.http_policy,
        cancel_rx: ctx.cancel_watcher(),
        on_progress: |p| ctx.set_running(p),
    };
    execute_http_async_job_with_env(
        &mut env,
        tool_kind,
        cfg,
        params,
        input_media_path,
        video_ref_paths,
        secret_store,
        redactions,
    )
    .await
}

struct HttpAsyncExecEnv<'a, F>
where
    F: FnMut(f32) -> bool,
{
    canonical_dir: &'a Path,
    http_policy: HttpEndpointPolicy,
    cancel_rx: watch::Receiver<bool>,
    on_progress: F,
}

impl<F> HttpAsyncExecEnv<'_, F>
where
    F: FnMut(f32) -> bool,
{
    fn is_cancelled(&self) -> bool {
        *self.cancel_rx.borrow()
    }

    fn cancel_watcher(&self) -> watch::Receiver<bool> {
        self.cancel_rx.clone()
    }
}

#[allow(clippy::too_many_arguments)]
async fn execute_http_async_job_with_env<F>(
    env: &mut HttpAsyncExecEnv<'_, F>,
    tool_kind: MediaToolKind,
    cfg: &HttpAsyncBackendConfig,
    params: &BTreeMap<String, Value>,
    input_media_path: Option<&Path>,
    video_ref_paths: ResolvedVideoRefPaths<'_>,
    secret_store: &UserSecretStore,
    redactions: &mut Vec<String>,
) -> Result<ExecutionOutcome, DaemonError>
where
    F: FnMut(f32) -> bool,
{
    let deadline = Instant::now() + Duration::from_millis(cfg.timeout_ms);
    let http_policy = env.http_policy;
    let effective_max_download_bytes = effective_max_artifact_bytes(tool_kind, cfg.max_download_bytes);

    let mut exec_params = params.clone();
    let has_inline_image =
        http_submit_requires_inline_image(cfg.submit.method, &cfg.submit.body_template);
    let body_budget = if has_inline_image {
        let input_path = input_media_path.ok_or(DaemonError::InvalidMediaToolRequest {
            reason: "submit.body_template requires {input_image_base64} but no input image was provided",
        })?;
        let path_owned = input_path.to_path_buf();
        let max_raw_bytes = MAX_COPY_IMPORT_BYTES as usize;
        let encoded_b64 = tokio::task::spawn_blocking(move || {
            read_and_encode_base64_readonly(&path_owned, max_raw_bytes)
        })
        .await
        .map_err(|err| DaemonError::Transport {
            reason: format!("input image base64 encoding task failed: {err}"),
        })??;
        exec_params.insert("input_image_base64".to_string(), Value::String(encoded_b64));
        MAX_HTTP_MEDIA_BODY_BYTES
    } else {
        MAX_HTTP_BODY_BYTES
    };

    let submit_headers = resolve_headers(&cfg.submit.headers, secret_store, redactions)?;
    let submit_body_bytes = match cfg.submit.method {
        HttpMethod::Get => None,
        HttpMethod::Post | HttpMethod::Put => {
            let submit_body = render_body_template_with_budget_and_video_refs(
                &cfg.submit.body_template,
                &exec_params,
                video_ref_paths,
                secret_store,
                redactions,
                body_budget,
            )?;
            let encoded = serde_json::to_vec(&submit_body)
                .map_err(|source| DaemonError::MalformedJson { source })?;
            if encoded.len() > body_budget {
                return Err(DaemonError::InvalidMediaToolRequest {
                    reason: "rendered HTTP submit body exceeds maximum allowed byte size",
                });
            }
            Some(encoded)
        }
    };

    let submit_url = if cfg.submit.url.contains("{voice_id}") {
        let encoded_voice =
            validate_url_path_voice_id(params.get("voice_id").and_then(Value::as_str))?;
        let expanded = cfg.submit.url.replace("{voice_id}", &encoded_voice);
        validate_http_endpoint_url(&expanded, http_policy)?;
        validate_no_dot_url_path_segments(&expanded)?;
        expanded
    } else {
        cfg.submit.url.clone()
    };

    if env.is_cancelled() {
        return Ok(ExecutionOutcome::Cancelled);
    }

    let submit_bytes = match send_bounded_http_request(
        &submit_url,
        HttpUrlMode::ManifestEndpoint,
        cfg.submit.method,
        &submit_headers,
        submit_body_bytes,
        remaining_until(deadline)?,
        cfg.max_response_bytes,
        http_policy,
        env.cancel_watcher(),
    )
    .await?
    {
        HttpTransferOutcome::Body(bytes) => bytes,
        HttpTransferOutcome::Cancelled => return Ok(ExecutionOutcome::Cancelled),
    };

    let submit_json = parse_bounded_json(&submit_bytes)?;

    let final_json = if let Some(poll_spec) = &cfg.poll {
        let (poll_url, poll_url_mode) = if poll_spec.url_template.contains("{job_id}") {
            let job_id_path = cfg.submit.job_id_path.as_deref().ok_or(
                DaemonError::InvalidMediaToolRequest {
                    reason: "HttpAsync poll spec requires submit.job_id_path when poll.url_template contains {job_id}",
                },
            )?;
            let remote_job_id = extract_json_string(&submit_json, job_id_path).ok_or(
                DaemonError::InvalidMediaToolRequest {
                    reason: "submit response missing string job_id at submit.job_id_path",
                },
            )?;
            validate_remote_job_id(&remote_job_id)?;
            (
                poll_spec.url_template.replace("{job_id}", &remote_job_id),
                HttpUrlMode::PollWithJobId,
            )
        } else {
            (
                poll_spec.url_template.clone(),
                HttpUrlMode::ManifestEndpoint,
            )
        };
        let poll_headers = resolve_headers(&poll_spec.headers, secret_store, redactions)?;

        let mut settled_json: Option<Value> = None;
        for attempt in 1..=poll_spec.max_attempts {
            if env.is_cancelled() {
                return Ok(ExecutionOutcome::Cancelled);
            }
            let poll_bytes = match send_bounded_http_request(
                &poll_url,
                poll_url_mode,
                poll_spec.method,
                &poll_headers,
                None,
                remaining_until(deadline)?,
                cfg.max_response_bytes,
                http_policy,
                env.cancel_watcher(),
            )
            .await?
            {
                HttpTransferOutcome::Body(bytes) => bytes,
                HttpTransferOutcome::Cancelled => return Ok(ExecutionOutcome::Cancelled),
            };

            let poll_json = parse_bounded_json(&poll_bytes)?;
            if let Some(progress_path) = &poll_spec.progress_path
                && let Some(raw_progress) = extract_json_f32(&poll_json, progress_path)
            {
                let normalized = if raw_progress > 1.0 && raw_progress <= 100.0 {
                    raw_progress / 100.0
                } else {
                    raw_progress
                };
                if !(env.on_progress)(normalized) {
                    return Ok(ExecutionOutcome::Cancelled);
                }
            }

            let status_str = extract_json_string(&poll_json, &poll_spec.status_path).ok_or(
                DaemonError::InvalidMediaToolRequest {
                    reason: "poll response missing string status at poll.status_path",
                },
            )?;
            if poll_spec.succeeded_values.iter().any(|s| s == &status_str) {
                settled_json = Some(poll_json);
                break;
            }
            if poll_spec.failed_values.iter().any(|s| s == &status_str) {
                let err_detail = poll_spec
                    .error_path
                    .as_deref()
                    .and_then(|p| extract_json_string(&poll_json, p))
                    .unwrap_or_else(|| format!("provider reported failed status `{status_str}`"));
                return Err(DaemonError::Transport { reason: err_detail });
            }

            if attempt == poll_spec.max_attempts {
                return Err(DaemonError::Transport {
                    reason: format!(
                        "HttpAsync polling exceeded maximum attempts ({})",
                        poll_spec.max_attempts
                    ),
                });
            }

            let sleep_dur = Duration::from_millis(poll_spec.interval_ms).min(remaining_until(deadline)?);
            let mut cancel_rx = env.cancel_watcher();
            tokio::select! {
                biased;
                () = wait_for_cancel(&mut cancel_rx) => {
                    return Ok(ExecutionOutcome::Cancelled);
                }
                () = tokio::time::sleep(sleep_dur) => {}
            }
        }

        settled_json.ok_or_else(|| DaemonError::Transport {
            reason: "HttpAsync polling did not produce a terminal response".to_string(),
        })?
    } else {
        submit_json
    };

    if env.is_cancelled() {
        return Ok(ExecutionOutcome::Cancelled);
    }

    let artifact_bytes = if let Some(url_path) = &cfg.result.result_url_path
        && let Some(result_url) = extract_json_string(&final_json, url_path)
    {
        validate_http_download_url(&result_url, http_policy)?;
        match send_bounded_http_request(
            &result_url,
            HttpUrlMode::PresignedDownload,
            HttpMethod::Get,
            &[],
            None,
            remaining_until(deadline)?,
            effective_max_download_bytes,
            http_policy,
            env.cancel_watcher(),
        )
        .await?
        {
            HttpTransferOutcome::Body(bytes) => bytes,
            HttpTransferOutcome::Cancelled => return Ok(ExecutionOutcome::Cancelled),
        }
    } else if let Some(b64_path) = &cfg.result.result_base64_path
        && let Some(raw_b64) = extract_json_string(&final_json, b64_path)
    {
        decode_base64_bounded(&raw_b64, effective_max_download_bytes)?
    } else {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "provider result missing configured result_url_path / result_base64_path",
        });
    };

    if artifact_bytes.is_empty() {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "downloaded media artifact is empty",
        });
    }

    if env.is_cancelled() {
        return Ok(ExecutionOutcome::Cancelled);
    }

    let artifact_guard = allocate_temp_artifact_path(env.canonical_dir, &cfg.result.output_extension)?;
    let out_path = artifact_guard.path().to_path_buf();
    tokio::task::spawn_blocking(move || {
        fs::write(&out_path, &artifact_bytes).map_err(|source| DaemonError::Io {
            path: out_path,
            source,
        })
    })
    .await
    .map_err(|err| DaemonError::Transport {
        reason: format!("failed to write temporary artifact: {err}"),
    })??;

    Ok(ExecutionOutcome::Artifact(artifact_guard))
}

async fn import_generated_media_with_rollback(
    canonical_dir: &Path,
    temp_artifact_path: &Path,
    asset_id: String,
    asset_file_name: String,
) -> Result<(SmartMedia, Option<PathBuf>), DaemonError> {
    let existing_assets_before = snapshot_existing_asset_files(canonical_dir);
    let dir_for_import = canonical_dir.to_path_buf();
    let src_for_import = temp_artifact_path.to_path_buf();

    let imported: SmartMedia = tokio::task::spawn_blocking(move || {
        smart_media_import(
            &dir_for_import,
            &src_for_import,
            &asset_id,
            ImportOptions {
                asset_file_name: Some(asset_file_name),
                is_ai_generated: true,
            },
        )
    })
    .await
    .map_err(|err| DaemonError::Transport {
        reason: format!("Smart Media import task failed: {err}"),
    })?
    .map_err(DaemonError::Media)?;

    let newly_created_asset = match imported.storage {
        MediaStorage::CopiedAsset | MediaStorage::ReflinkedAsset => {
            let candidate = canonical_dir.join(&imported.asset_path);
            let existed = existing_assets_before.contains(&candidate)
                || fs::canonicalize(&candidate)
                    .ok()
                    .is_some_and(|canon| existing_assets_before.contains(&canon));
            if existed { None } else { Some(candidate) }
        }
        MediaStorage::PathReference => None,
    };

    Ok((imported, newly_created_asset))
}

fn build_provenance_ext_command(
    project: &Project,
    imported: &SmartMedia,
    tool: &MediaToolManifest,
    backend_kind: MediaToolBackendKind,
    sanitized_params: BTreeMap<String, Value>,
) -> Result<ProtoCommand, DaemonError> {
    let mut provenance = read_media_provenance_ext(project)?.unwrap_or(MediaProvenanceExt {
        schema_version: MEDIA_PROVENANCE_SCHEMA_VERSION,
        entries: BTreeMap::new(),
    });
    let entry = MediaProvenanceEntry {
        asset_id: imported.id.clone(),
        relative_path: imported.asset_path.clone(),
        tool_id: tool.id.clone(),
        tool_kind: tool.kind,
        backend_kind,
        created_at: now_rfc3339(),
        sanitized_params,
        asset_sha256: imported.sha256.clone(),
    };
    entry.validate()?;
    provenance.entries.insert(imported.id.clone(), entry);
    provenance.validate()?;
    let prov_value = serde_json::to_value(&provenance)
        .map_err(|source| DaemonError::MalformedJson { source })?;
    Ok(ProtoCommand::SetProjectExt {
        namespace: MEDIA_PROVENANCE_EXT_NAMESPACE.to_string(),
        value: Some(prov_value),
    })
}

fn build_image_gen_param_maps(
    request: &ImageGenRequest,
) -> (BTreeMap<String, Value>, BTreeMap<String, Value>) {
    let mut template_params = BTreeMap::new();
    let mut provenance_params = BTreeMap::new();

    template_params.insert("prompt".to_string(), Value::String(request.prompt.clone()));
    provenance_params.insert("prompt".to_string(), Value::String(request.prompt.clone()));

    if let Some(neg) = &request.negative_prompt {
        template_params.insert("negative_prompt".to_string(), Value::String(neg.clone()));
        provenance_params.insert("negative_prompt".to_string(), Value::String(neg.clone()));
    }
    if let (Some(w), Some(h)) = (request.width, request.height) {
        template_params.insert("width".to_string(), Value::Number(w.into()));
        template_params.insert("height".to_string(), Value::Number(h.into()));
        provenance_params.insert("width".to_string(), Value::Number(w.into()));
        provenance_params.insert("height".to_string(), Value::Number(h.into()));
    }
    if let Some(ratio) = &request.aspect_ratio {
        template_params.insert("aspect_ratio".to_string(), Value::String(ratio.clone()));
        provenance_params.insert("aspect_ratio".to_string(), Value::String(ratio.clone()));
    }
    if let Some(seed) = request.seed {
        template_params.insert("seed".to_string(), Value::Number(seed.into()));
        provenance_params.insert("seed".to_string(), Value::Number(seed.into()));
    }
    if !request.reference_asset_ids.is_empty() {
        provenance_params.insert(
            "reference_asset_ids".to_string(),
            Value::Array(
                request
                    .reference_asset_ids
                    .iter()
                    .cloned()
                    .map(Value::String)
                    .collect(),
            ),
        );
    }

    (template_params, provenance_params)
}

/// Resolves and validates a target Deliverable and static Page for an `image_gen` placement.
pub(crate) fn resolve_image_gen_placement<'a>(
    project: &'a Project,
    target: &ImageGenPlacement,
) -> Result<(&'a Deliverable, &'a Page), DaemonError> {
    let deliverable = project
        .deliverables
        .get(&target.deliverable_id)
        .ok_or_else(|| {
            DaemonError::Doc(DocError::MissingReference {
                kind: "deliverable",
                id: target.deliverable_id.clone(),
            })
        })?;
    let comp = project
        .compositions
        .get(&deliverable.composition_id)
        .ok_or_else(|| {
            DaemonError::Doc(DocError::MissingReference {
                kind: "composition",
                id: deliverable.composition_id.clone(),
            })
        })?;
    let page = match &comp.body {
        CompositionKind::Static { pages } => {
            pages
                .get(target.page_index)
                .ok_or(DaemonError::InvalidMediaToolRequest {
                    reason: "placement page_index is out of bounds for target Deliverable",
                })?
        }
        CompositionKind::Timed { .. } => {
            return Err(DaemonError::InvalidMediaToolRequest {
                reason: "image_gen placement requires a static Deliverable Composition",
            });
        }
    };
    Ok((deliverable, page))
}

struct ValidatedImageGenRaster {
    width: u32,
    height: u32,
    ext: &'static str,
    sha256: String,
}

/// Validates that an `image_gen` output file is a regular non-symlink file within byte limits
/// and fully decodes as a PNG, JPEG, or WebP raster image within `1..=MAX_CANVAS_DIMENSION` and
/// bounded decoder memory limits. Returns verified dimensions, canonical extension, and SHA-256.
fn validate_image_gen_raster_file(
    path: &Path,
    max_artifact_bytes: usize,
) -> Result<ValidatedImageGenRaster, DaemonError> {
    validate_no_traversal(path)?;
    let sym_meta = fs::symlink_metadata(path).map_err(|source| DaemonError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if sym_meta.file_type().is_symlink() {
        return Err(DaemonError::Doc(DocError::PathTraversal {
            path: path.to_path_buf(),
        }));
    }
    if !sym_meta.is_file() {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "image_gen output must be a regular file",
        });
    }
    let effective_limit = (max_artifact_bytes as u64).min(MAX_COPY_IMPORT_BYTES);
    if sym_meta.len() == 0 {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "image_gen output file is empty",
        });
    }
    if sym_meta.len() > effective_limit {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "image_gen output exceeds maximum allowed byte size",
        });
    }

    let file = File::open(path).map_err(|source| DaemonError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let mut bytes = Vec::with_capacity(
        usize::try_from(sym_meta.len())
            .unwrap_or(0)
            .min(effective_limit as usize),
    );
    file.take(effective_limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|source| DaemonError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    if bytes.is_empty() {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "image_gen output file is empty",
        });
    }
    if (bytes.len() as u64) > effective_limit {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "image_gen output exceeds maximum allowed byte size",
        });
    }

    let (width, height, ext) =
        validate_raster_image_bytes(&bytes).map_err(|_| DaemonError::InvalidMediaToolRequest {
            reason: "image_gen output is not a valid decodable raster image (PNG, JPG, or WebP) within dimension and memory limits",
        })?;
    let sha256 = sha256_bytes(&bytes);
    Ok(ValidatedImageGenRaster {
        width,
        height,
        ext,
        sha256,
    })
}

fn allocate_unique_generated_layer_id(asset_id: &str, existing_layers: &[Layer]) -> String {
    let base = format!("layer-{asset_id}");
    if !existing_layers.iter().any(|l| l.id == base) {
        return base;
    }
    for idx in 2u32..=10_000 {
        let candidate = format!("layer-{asset_id}-{idx}");
        if !existing_layers.iter().any(|l| l.id == candidate) {
            return candidate;
        }
    }
    format!(
        "layer-{asset_id}-{}",
        TEMP_ARTIFACT_COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

struct ProbedVideoArtifact {
    width: u32,
    height: u32,
    duration_ticks: Ticks,
    frame_rate: FrameRate,
    has_audio: bool,
}

async fn import_and_commit_generated_artifact(
    ctx: &MediaJobRunContext,
    spec: &MediaJobExecutionSpec,
    backend_kind: MediaToolBackendKind,
    max_artifact_bytes: usize,
    redactions: &[String],
    temp_artifact_path: &Path,
) -> Result<CommittedMediaArtifact, DaemonError> {
    let tool = &spec.tool;
    let params = &spec.provenance_params;
    let input_media_id = spec.input_media_id.as_deref();
    let placement = spec.placement.as_ref();
    let matte_plan = spec.matte_plan.as_ref();
    let video_gen_opts = spec.video_gen.as_ref();
    let inpaint_ctx = spec.inpaint_ctx.as_ref();
    let turn_context = spec
        .turn_context
        .as_ref()
        .or_else(|| matte_plan.and_then(|p| p.turn_context.as_ref()))
        .or_else(|| inpaint_ctx.and_then(|inp| inp.turn_context.as_ref()));

    // For `video_gen` (both typed `/v1/media-jobs/video-gen` and generic `/v1/media-jobs/start`),
    // enforce the allowed video container extension and probe video + audio streams strictly
    // BEFORE touching `<project>/assets/`.
    let is_video_gen = video_gen_opts.is_some() || tool.kind == MediaToolKind::VideoGen;
    let raw_temp_ext = temp_artifact_path
        .extension()
        .and_then(|e| e.to_str())
        .filter(|e| !e.is_empty() && e.bytes().all(|b| b.is_ascii_alphanumeric()));
    if is_video_gen {
        let valid_video_ext = raw_temp_ext.is_some_and(|e| {
            let lower = e.to_ascii_lowercase();
            ALLOWED_VIDEO_OUTPUT_EXTENSIONS
                .iter()
                .any(|allowed| *allowed == lower)
        });
        if !valid_video_ext {
            return Err(DaemonError::InvalidMediaToolRequest {
                reason: "video_gen artifact extension must be one of: mp4, mov, webm",
            });
        }
    }

    let probed_video = if is_video_gen {
        let probe_path = temp_artifact_path.to_path_buf();
        let probed = tokio::task::spawn_blocking(move || -> Result<ProbedVideoArtifact, DaemonError> {
            let vp = probe_video(&probe_path).map_err(DaemonError::Media)?;
            let duration_ticks = if vp.duration > Ticks::ZERO {
                vp.duration
            } else if vp.frame_count > 0 {
                i64::try_from(vp.frame_count)
                    .ok()
                    .and_then(|frames| vp.frame_rate.frame_to_ticks(frames).ok())
                    .filter(|dur| *dur > Ticks::ZERO)
                    .ok_or(DaemonError::InvalidMediaToolRequest {
                        reason: "generated video duration could not be converted to exact Ticks",
                    })?
            } else {
                return Err(DaemonError::InvalidMediaToolRequest {
                    reason: "generated video reported non-positive duration",
                });
            };
            let has_audio = probe_audio(&probe_path).is_ok();
            Ok(ProbedVideoArtifact {
                width: vp.width,
                height: vp.height,
                duration_ticks,
                frame_rate: vp.frame_rate,
                has_audio,
            })
        })
        .await
        .map_err(|err| DaemonError::Transport {
            reason: format!("video probe task failed: {err}"),
        })??;
        Some(probed)
    } else {
        None
    };

    let validated_raster = match tool.kind {
        MediaToolKind::ImageGen => {
            let path_for_check = temp_artifact_path.to_path_buf();
            let validated = tokio::task::spawn_blocking(move || {
                validate_image_gen_raster_file(&path_for_check, max_artifact_bytes)
            })
            .await
            .map_err(|err| DaemonError::Transport {
                reason: format!("image_gen raster validation task failed: {err}"),
            })??;
            Some(validated)
        }
        MediaToolKind::Transcribe
        | MediaToolKind::MatteSegment
        | MediaToolKind::AudioSynth
        | MediaToolKind::VideoGen
        | MediaToolKind::InpaintEdit => None,
    };

    let raw_dir = ctx.canonical_dir.to_string_lossy();
    let (canonical_dir, session_lock) = ctx.state.get_or_open_session(&raw_dir).await?;
    let mut session = session_lock.lock().await;
    ctx.state
        .reload_session_and_notify(&canonical_dir, &mut session)?;

    let asset_id = allocate_unique_generated_asset_id(&tool.id, &session.engine.project().media);
    let ext = if tool.kind == MediaToolKind::MatteSegment {
        "png"
    } else if let Some(validated) = validated_raster.as_ref() {
        validated.ext
    } else {
        raw_temp_ext.unwrap_or("bin")
    };
    let asset_file_name = format!("{asset_id}.{ext}");

    let existing_assets_before = snapshot_existing_asset_files(&canonical_dir);
    let dir_for_import = canonical_dir.clone();
    let src_for_import = temp_artifact_path.to_path_buf();

    let imported: SmartMedia = tokio::task::spawn_blocking(move || {
        smart_media_import(
            &dir_for_import,
            &src_for_import,
            &asset_id,
            ImportOptions {
                asset_file_name: Some(asset_file_name),
                is_ai_generated: true,
            },
        )
    })
    .await
    .map_err(|err| DaemonError::Transport {
        reason: format!("Smart Media import task failed: {err}"),
    })?
    .map_err(DaemonError::Media)?;

    let newly_created_asset = match imported.storage {
        MediaStorage::CopiedAsset | MediaStorage::ReflinkedAsset => {
            let candidate = canonical_dir.join(&imported.asset_path);
            let existed = existing_assets_before.contains(&candidate)
                || fs::canonicalize(&candidate)
                    .ok()
                    .is_some_and(|canon| existing_assets_before.contains(&canon));
            if existed { None } else { Some(candidate) }
        }
        MediaStorage::PathReference => None,
    };

    // Re-validate the imported destination file under `<project>/assets/` before committing so
    // any concurrent overwrite of `{output_path}` after initial validation cannot import non-RGBA bytes.
    if tool.kind == MediaToolKind::MatteSegment {
        let imported_disk = canonical_dir.join(&imported.asset_path);
        let max_bytes_u64 = max_artifact_bytes as u64;
        let recheck = tokio::task::spawn_blocking(move || {
            validate_rgba_png_file(&imported_disk, max_bytes_u64)
        })
        .await
        .map_err(|err| DaemonError::Transport {
            reason: format!("RGBA PNG post-import validation task failed: {err}"),
        })
        .and_then(|res| res.map_err(DaemonError::Render));
        if let Err(err) = recheck {
            if let Some(created) = newly_created_asset.as_deref() {
                rollback_imported_asset_file(&canonical_dir, created);
            }
            return Err(err);
        }
    }

    if let Some(validated) = &validated_raster {
        if imported.kind != MediaKind::Image || imported.storage != MediaStorage::CopiedAsset {
            if let Some(created) = newly_created_asset.as_deref() {
                rollback_imported_asset_file(&canonical_dir, created);
            }
            return Err(DaemonError::InvalidMediaToolRequest {
                reason: "image_gen output must import as a copied image Smart Media asset",
            });
        }
        if imported.sha256 != validated.sha256
            || imported.width != validated.width
            || imported.height != validated.height
        {
            if let Some(created) = newly_created_asset.as_deref() {
                rollback_imported_asset_file(&canonical_dir, created);
            }
            return Err(DaemonError::InvalidMediaToolRequest {
                reason: "image_gen output changed between validation and Smart Media import",
            });
        }
    }

    struct PlacedLayerMeta {
        layer_id: String,
        deliverable_id: String,
        page_id: String,
    }

    type BuiltMediaArtifactTx = (
        Transaction,
        Option<PlacedLayerMeta>,
        Option<MatteSegmentResult>,
        Option<VideoGenResult>,
    );

    let build_tx = || -> Result<BuiltMediaArtifactTx, DaemonError> {
        let project = session.engine.project();
        if is_video_gen && imported.kind != MediaKind::Video {
            return Err(DaemonError::InvalidMediaToolRequest {
                reason: "video_gen artifact did not import as a Video Smart Media asset",
            });
        }
        let mut sanitized_params = if let Some(inp) = inpaint_ctx {
            let mut map = BTreeMap::new();
            map.insert(
                PARAM_MODE.to_string(),
                Value::String(inp.mode.as_str().to_string()),
            );
            map.insert(
                PROV_SOURCE_ASSET_ID.to_string(),
                Value::String(inp.source_asset_id.clone()),
            );
            map.insert(
                PROV_APPLY_MODE.to_string(),
                Value::String(inp.apply_mode.as_str().to_string()),
            );
            map.insert(
                PROV_MASK_KIND.to_string(),
                Value::String(inp.mask_kind.to_string()),
            );
            let prompt_val = match inp.sanitized_prompt.as_deref() {
                Some(p) => sanitize_json_value(&Value::String(p.to_string()), redactions, 0),
                None => Value::String(String::new()),
            };
            map.insert(PARAM_PROMPT.to_string(), prompt_val);
            if let Some(seed) = inp.seed {
                map.insert(PARAM_SEED.to_string(), Value::Number(seed.into()));
            }
            map
        } else {
            sanitize_provenance_params(params, redactions)
        };
        if matte_plan.is_some() {
            // Structured `foreground_hint` is already persisted when present; drop the template-only
            // serialized `hint_json` helper parameter from persisted provenance.
            sanitized_params.remove("hint_json");
        }
        if inpaint_ctx.is_none()
            && let Some(source_id) = matte_plan
                .map(|p| p.source_asset_id.as_str())
                .or(input_media_id)
        {
            sanitized_params.insert(
                MEDIA_PROVENANCE_SOURCE_ASSET_ID_KEY.to_string(),
                Value::String(source_id.to_string()),
            );
        }
        let prov_cmd = build_provenance_ext_command(
            project,
            &imported,
            tool,
            backend_kind,
            sanitized_params,
        )?;

        let mut commands = vec![
            ProtoCommand::AddSmartMedia {
                media: imported.clone(),
            },
            prov_cmd,
        ];

        let (tx_label, placed_meta, prevalidated_matte, prevalidated_video) =
            if let Some(plan) = matte_plan {
                let (label, extra_cmds, created_layer_id) =
                    build_matte_apply_commands(project, plan, &imported.id, &tool.id)?;
                commands.extend(extra_cmds);
                // Validate MatteSegmentResult BEFORE committing so an invalid resolved identifier
                // never leaves a committed document mutation behind on a Failed job.
                let candidate_res = MatteSegmentResult {
                    job_id: ctx.job_id.as_str().to_string(),
                    tool_id: tool.id.clone(),
                    source_asset_id: plan.source_asset_id.clone(),
                    output_asset_id: imported.id.clone(),
                    relative_path: imported.asset_path.clone(),
                    width: imported.width,
                    height: imported.height,
                    sha256: imported.sha256.clone(),
                    apply_mode: plan.apply_mode,
                    composition_id: plan.layer_target.as_ref().map(|t| t.composition_id.clone()),
                    page_id: plan.layer_target.as_ref().map(|t| t.page_id.clone()),
                    target_layer_id: plan.layer_target.as_ref().map(|t| t.layer_id.clone()),
                    created_layer_id,
                    revision: None,
                };
                candidate_res.validate().map_err(DaemonError::Proto)?;
                (label, None, Some(candidate_res), None)
            } else if let (Some(opts), Some(probed)) = (video_gen_opts, probed_video.as_ref()) {
                let (clip_id, audio_clip_id) =
                    if let Some(deliv_id) = opts.request.deliverable_id.as_deref() {
                        let (placement_cmds, v_clip_id, a_clip_id) =
                            build_video_gen_placement_commands(
                                project,
                                deliv_id,
                                opts.request.track_id.as_deref(),
                                opts.request.timeline_start_ticks.unwrap_or(Ticks::ZERO),
                                &imported.id,
                                &opts.request.prompt,
                                redactions,
                                probed.duration_ticks,
                                probed.has_audio,
                            )?;
                        commands.extend(placement_cmds);
                        (Some(v_clip_id), a_clip_id)
                    } else {
                        (None, None)
                    };
                let result = VideoGenResult {
                    job_id: ctx.job_id.as_str().to_string(),
                    asset_id: imported.id.clone(),
                    relative_path: imported.asset_path.clone(),
                    duration_ticks: probed.duration_ticks,
                    width: probed.width,
                    height: probed.height,
                    frame_rate: probed.frame_rate,
                    has_audio: probed.has_audio,
                    clip_id,
                    audio_clip_id,
                };
                result.validate().map_err(DaemonError::Proto)?;
                (
                    format!("Generate Smart Media `{}` via `{}`", imported.id, tool.id),
                    None,
                    None,
                    Some(result),
                )
            } else if let Some(target) = placement {
                let (deliverable, page) = resolve_image_gen_placement(project, target)?;

                let layer_id = allocate_unique_generated_layer_id(&imported.id, &page.layers);
                let layer_name = match target.layer_name.as_deref() {
                    Some(explicit) => {
                        validate_label(explicit, "placement.layer_name")?;
                        explicit.to_string()
                    }
                    None => format!("Generated Image ({})", tool.name),
                };
                let fit_scale = if imported.width > page.width || imported.height > page.height {
                    (page.width as f32 / imported.width.max(1) as f32)
                        .min(page.height as f32 / imported.height.max(1) as f32)
                } else {
                    1.0
                };
                let layer = Layer {
                    id: layer_id.clone(),
                    name: layer_name,
                    visible: true,
                    locked: false,
                    opacity: 1.0,
                    transform: Transform2D {
                        x: page.width as f32 / 2.0,
                        y: page.height as f32 / 2.0,
                        scale_x: fit_scale,
                        scale_y: fit_scale,
                        rotation_deg: 0.0,
                    },
                    content: LayerKind::Image {
                        media_id: imported.id.clone(),
                    },
                };

                commands.push(ProtoCommand::AddLayer {
                    composition_id: deliverable.composition_id.clone(),
                    page_id: page.id.clone(),
                    layer,
                    index: None,
                });
                (
                    format!(
                        "Generate & place Smart Media `{}` via `{}`",
                        imported.id, tool.id
                    ),
                    Some(PlacedLayerMeta {
                        layer_id,
                        deliverable_id: target.deliverable_id.clone(),
                        page_id: page.id.clone(),
                    }),
                    None,
                    None,
                )
            } else if let Some(inp) = inpaint_ctx {
                match inp.apply_mode {
                    InpaintApplyMode::ImportOnly => {}
                    InpaintApplyMode::ReplaceLayerAsset => {
                        let target = inp.layer_target.as_ref().ok_or(
                            DaemonError::InvalidMediaToolRequest {
                                reason: "replace_layer_asset requires a resolved target Image Layer",
                            },
                        )?;
                        let layer = find_static_layer(
                            project,
                            &target.composition_id,
                            &target.page_id,
                            &target.layer_id,
                        )
                        .ok_or(DaemonError::InvalidMediaToolRequest {
                            reason: "target Image Layer no longer exists in Project",
                        })?;
                        if layer.locked {
                            return Err(DaemonError::InvalidMediaToolRequest {
                                reason: "cannot replace_layer_asset on a locked Image Layer",
                            });
                        }
                        if !matches!(layer.content, LayerKind::Image { .. }) {
                            return Err(DaemonError::InvalidMediaToolRequest {
                                reason: "target layer is no longer an Image Layer",
                            });
                        }
                        commands.push(ProtoCommand::UpdateLayer {
                            composition_id: target.composition_id.clone(),
                            page_id: target.page_id.clone(),
                            layer_id: target.layer_id.clone(),
                            name: None,
                            opacity: None,
                            transform: None,
                            content: Some(LayerKind::Image {
                                media_id: imported.id.clone(),
                            }),
                        });
                    }
                    InpaintApplyMode::AddLayerAbove => {
                        let target = inp.layer_target.as_ref().ok_or(
                            DaemonError::InvalidMediaToolRequest {
                                reason: "add_layer_above requires a resolved target Image Layer",
                            },
                        )?;
                        let (target_idx, target_page, target_layer) =
                            find_static_layer_with_index(
                                project,
                                &target.composition_id,
                                &target.page_id,
                                &target.layer_id,
                            )?;
                        if !matches!(target_layer.content, LayerKind::Image { .. }) {
                            return Err(DaemonError::InvalidMediaToolRequest {
                                reason: "target layer is no longer an Image Layer",
                            });
                        }
                        let new_layer_id =
                            allocate_unique_inpaint_layer_id(&target.layer_id, &target_page.layers);
                        let new_layer = Layer {
                            id: new_layer_id,
                            name: format!("{} ({})", target_layer.name, inp.mode.as_str()),
                            visible: true,
                            locked: false,
                            opacity: target_layer.opacity,
                            transform: target_layer.transform,
                            content: LayerKind::Image {
                                media_id: imported.id.clone(),
                            },
                        };
                        commands.push(ProtoCommand::AddLayer {
                            composition_id: target.composition_id.clone(),
                            page_id: target.page_id.clone(),
                            layer: new_layer,
                            index: Some(target_idx.saturating_add(1)),
                        });
                    }
                }
                (
                    format!(
                        "Inpaint ({}) Smart Media `{}` via `{}`",
                        inp.mode.as_str(),
                        imported.id,
                        tool.id
                    ),
                    None,
                    None,
                    None,
                )
            } else {
                (
                    format!("Generate Smart Media `{}` via `{}`", imported.id, tool.id),
                    None,
                    None,
                    None,
                )
            };

        let tx = Transaction::new(tx_label, commands).map_err(DaemonError::Proto)?;
        Ok((tx, placed_meta, prevalidated_matte, prevalidated_video))
    };

    let (tx, placed_meta, mut matte_result, video_result) = match build_tx() {
        Ok(quad) => quad,
        Err(err) => {
            if let Some(created) = newly_created_asset.as_deref() {
                rollback_imported_asset_file(&canonical_dir, created);
            }
            return Err(err);
        }
    };

    let diff = match commit_with_turn_context(
        &ctx.state,
        &canonical_dir,
        &mut session,
        tx,
        turn_context,
    )
    .await
    {
        Ok(diff) => diff,
        Err(err) => {
            if let Some(created) = newly_created_asset.as_deref() {
                rollback_imported_asset_file(&canonical_dir, created);
            }
            return Err(err);
        }
    };

    if let Some(res) = matte_result.as_mut() {
        res.revision = Some(diff.revision);
    }

    let (layer_id, deliverable_id, page_id) = match placed_meta {
        Some(meta) => (Some(meta.layer_id), Some(meta.deliverable_id), Some(meta.page_id)),
        None => (None, None, None),
    };

    Ok(CommittedMediaArtifact {
        image_gen: ImageGenResult {
            job_id: ctx.job_id.as_str().to_string(),
            tool_id: tool.id.clone(),
            asset_id: imported.id,
            relative_path: imported.asset_path,
            width: imported.width,
            height: imported.height,
            sha256: imported.sha256,
            layer_id,
            deliverable_id,
            page_id,
            revision: Some(diff.revision),
        },
        matte: matte_result,
        video_gen: video_result,
    })
}

#[allow(clippy::too_many_arguments)]
fn build_video_gen_placement_commands(
    project: &Project,
    deliverable_id: &str,
    requested_track_id: Option<&str>,
    start_ticks: Ticks,
    media_id: &str,
    prompt: &str,
    redactions: &[String],
    duration_ticks: Ticks,
    has_audio: bool,
) -> Result<(Vec<ProtoCommand>, String, Option<String>), DaemonError> {
    let deliverable = project.deliverables.get(deliverable_id).ok_or_else(|| {
        DaemonError::Doc(DocError::MissingReference {
            kind: "deliverable",
            id: deliverable_id.to_string(),
        })
    })?;
    let composition_id = deliverable.composition_id.clone();
    let composition = project.compositions.get(&composition_id).ok_or_else(|| {
        DaemonError::Doc(DocError::MissingReference {
            kind: "composition",
            id: composition_id.clone(),
        })
    })?;
    let timeline = match &composition.body {
        CompositionKind::Timed { timeline } => timeline,
        CompositionKind::Static { .. } => {
            return Err(DaemonError::InvalidMediaToolRequest {
                reason: "video_gen timeline placement requires a timed Composition Deliverable",
            });
        }
    };

    let placed_range = TimeRange::from_start_duration(start_ticks, duration_ticks)
        .map_err(|err| DaemonError::Doc(DocError::Time(err)))?;
    let mut commands = Vec::new();
    if placed_range.end > timeline.duration {
        commands.push(ProtoCommand::UpdateTimeline {
            composition_id: composition_id.clone(),
            duration: Some(placed_range.end),
            frame_rate: None,
            background: None,
        });
    }

    let audio_tracks = project.audio_tracks(&composition_id);
    let clip_name = sanitize_generated_clip_name(prompt, redactions, media_id);
    let video_clip_id = allocate_unique_video_clip_id(timeline, audio_tracks, media_id);
    let video_clip = Clip {
        id: video_clip_id.clone(),
        name: clip_name.clone(),
        media_id: media_id.to_string(),
        timeline_in: start_ticks,
        duration: duration_ticks,
        source_in: Ticks::ZERO,
        playback_rate: Rational::ONE,
        opacity: 1.0,
        transform: Transform2D {
            x: (timeline.width as f32) * 0.5,
            y: (timeline.height as f32) * 0.5,
            scale_x: 1.0,
            scale_y: 1.0,
            rotation_deg: 0.0,
        },
    };

    if let Some(tid) = requested_track_id {
        let track = timeline
            .tracks
            .iter()
            .find(|t| t.id == tid)
            .ok_or_else(|| {
                DaemonError::Doc(DocError::MissingReference {
                    kind: "track",
                    id: tid.to_string(),
                })
            })?;
        if track.kind != TrackKind::Video {
            return Err(DaemonError::InvalidMediaToolRequest {
                reason: "video_gen target track must have kind TrackKind::Video",
            });
        }
        commands.push(ProtoCommand::AddClip {
            composition_id: composition_id.clone(),
            track_id: track.id.clone(),
            clip: video_clip,
        });
    } else if let Some(existing_track) = timeline
        .tracks
        .iter()
        .find(|t| t.kind == TrackKind::Video && !track_intersects_range(t, placed_range))
    {
        commands.push(ProtoCommand::AddClip {
            composition_id: composition_id.clone(),
            track_id: existing_track.id.clone(),
            clip: video_clip,
        });
    } else {
        let new_track_id = allocate_unique_video_track_id(timeline, audio_tracks);
        commands.push(ProtoCommand::AddTrack {
            composition_id: composition_id.clone(),
            track: Track {
                id: new_track_id,
                name: "Generated Video".to_string(),
                kind: TrackKind::Video,
                visible: true,
                clips: vec![video_clip],
            },
            index: None,
        });
    }

    let audio_clip_id = if has_audio {
        let a_clip_id = allocate_unique_video_gen_audio_clip_id(timeline, audio_tracks, media_id);
        let audio_clip = AudioClip {
            id: a_clip_id.clone(),
            name: clip_name,
            media_id: media_id.to_string(),
            timeline_in: start_ticks,
            duration: duration_ticks,
            source_in: Ticks::ZERO,
            playback_rate: Rational::ONE,
            gain: 1.0,
            muted: false,
        };
        if let Some(existing_audio_track) = audio_tracks
            .iter()
            .find(|t| !audio_track_intersects_range(t, placed_range))
        {
            commands.push(ProtoCommand::AddAudioClip {
                composition_id: composition_id.clone(),
                track_id: existing_audio_track.id.clone(),
                clip: audio_clip,
            });
        } else {
            let new_audio_track_id = allocate_unique_audio_track_id(timeline, audio_tracks);
            commands.push(ProtoCommand::AddAudioTrack {
                composition_id,
                track: AudioTrack {
                    id: new_audio_track_id,
                    name: "Generated Audio".to_string(),
                    gain: 1.0,
                    muted: false,
                    clips: vec![audio_clip],
                },
                index: None,
            });
        }
        Some(a_clip_id)
    } else {
        None
    };

    Ok((commands, video_clip_id, audio_clip_id))
}

fn track_intersects_range(track: &Track, range: TimeRange) -> bool {
    track
        .clips
        .iter()
        .any(|c| c.timeline_range().is_ok_and(|r| r.intersects(range)))
}

fn audio_track_intersects_range(track: &AudioTrack, range: TimeRange) -> bool {
    track
        .clips
        .iter()
        .any(|c| c.timeline_range().is_ok_and(|r| r.intersects(range)))
}

fn sanitize_generated_clip_name(prompt: &str, redactions: &[String], fallback_id: &str) -> String {
    if prompt.contains("${secret:") || prompt.contains("${env:") {
        return fallback_id.to_string();
    }
    let redacted = redact_secrets_in_text(prompt, redactions);
    let cleaned: String = redacted
        .chars()
        .filter(|c| !c.is_control())
        .take(48)
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        fallback_id.to_string()
    } else {
        trimmed.to_string()
    }
}

fn clip_id_exists(timeline: &zonda_doc::Timeline, audio_tracks: &[AudioTrack], cand: &str) -> bool {
    timeline
        .tracks
        .iter()
        .any(|t| t.clips.iter().any(|c| c.id == cand))
        || audio_tracks
            .iter()
            .any(|t| t.clips.iter().any(|c| c.id == cand))
}

fn track_id_exists(timeline: &zonda_doc::Timeline, audio_tracks: &[AudioTrack], cand: &str) -> bool {
    timeline.tracks.iter().any(|t| t.id == cand)
        || audio_tracks.iter().any(|t| t.id == cand)
}

fn allocate_unique_video_clip_id(
    timeline: &zonda_doc::Timeline,
    audio_tracks: &[AudioTrack],
    media_id: &str,
) -> String {
    let base = format!("clip-{media_id}");
    if !clip_id_exists(timeline, audio_tracks, &base) {
        return base;
    }
    for n in 2u64..=10_000 {
        let cand = format!("{base}-{n}");
        if !clip_id_exists(timeline, audio_tracks, &cand) {
            return cand;
        }
    }
    format!(
        "{base}-{}",
        TEMP_ARTIFACT_COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

fn allocate_unique_video_gen_audio_clip_id(
    timeline: &zonda_doc::Timeline,
    audio_tracks: &[AudioTrack],
    media_id: &str,
) -> String {
    let base = format!("aclip-{media_id}");
    if !clip_id_exists(timeline, audio_tracks, &base) {
        return base;
    }
    for n in 2u64..=10_000 {
        let cand = format!("{base}-{n}");
        if !clip_id_exists(timeline, audio_tracks, &cand) {
            return cand;
        }
    }
    format!(
        "{base}-{}",
        TEMP_ARTIFACT_COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

fn allocate_unique_video_track_id(
    timeline: &zonda_doc::Timeline,
    audio_tracks: &[AudioTrack],
) -> String {
    for n in 1u64..=10_000 {
        let cand = format!("track-video-gen-{n}");
        if !track_id_exists(timeline, audio_tracks, &cand) {
            return cand;
        }
    }
    format!(
        "track-video-gen-{}",
        TEMP_ARTIFACT_COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

fn allocate_unique_audio_track_id(
    timeline: &zonda_doc::Timeline,
    audio_tracks: &[AudioTrack],
) -> String {
    for n in 1u64..=10_000 {
        let cand = format!("track-audio-gen-{n}");
        if !track_id_exists(timeline, audio_tracks, &cand) {
            return cand;
        }
    }
    format!(
        "track-audio-gen-{}",
        TEMP_ARTIFACT_COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

fn build_matte_apply_commands(
    project: &zonda_doc::Project,
    plan: &MatteSegmentJobPlan,
    imported_asset_id: &str,
    tool_id: &str,
) -> Result<(String, Vec<ProtoCommand>, Option<String>), DaemonError> {
    match plan.apply_mode {
        MatteApplyMode::ImportOnly => Ok((
            format!("Matte cutout `{imported_asset_id}` via `{tool_id}`"),
            Vec::new(),
            None,
        )),
        MatteApplyMode::ReplaceLayerAsset => {
            let target = plan
                .layer_target
                .as_ref()
                .ok_or(DaemonError::InvalidMediaToolRequest {
                    reason: "replace_layer_asset requires a resolved target layer",
                })?;
            let (_, _, target_layer) = find_static_layer_with_index(
                project,
                &target.composition_id,
                &target.page_id,
                &target.layer_id,
            )?;
            if target_layer.locked {
                return Err(DaemonError::Engine(EngineError::LayerLocked {
                    layer_id: target.layer_id.clone(),
                }));
            }
            if !matches!(target_layer.content, LayerKind::Image { .. }) {
                return Err(DaemonError::InvalidMediaToolRequest {
                    reason: "matte_segment target layer must be an Image Layer",
                });
            }
            let cmd = ProtoCommand::UpdateLayer {
                composition_id: target.composition_id.clone(),
                page_id: target.page_id.clone(),
                layer_id: target.layer_id.clone(),
                name: None,
                opacity: None,
                transform: None,
                content: Some(LayerKind::Image {
                    media_id: imported_asset_id.to_string(),
                }),
            };
            Ok((
                format!(
                    "Remove background on layer `{}` via `{tool_id}`",
                    target.layer_id
                ),
                vec![cmd],
                None,
            ))
        }
        MatteApplyMode::AddLayerAbove => {
            let target = plan
                .layer_target
                .as_ref()
                .ok_or(DaemonError::InvalidMediaToolRequest {
                    reason: "add_layer_above requires a resolved target layer",
                })?;
            let (target_idx, page, target_layer) = find_static_layer_with_index(
                project,
                &target.composition_id,
                &target.page_id,
                &target.layer_id,
            )?;
            if !matches!(target_layer.content, LayerKind::Image { .. }) {
                return Err(DaemonError::InvalidMediaToolRequest {
                    reason: "matte_segment target layer must be an Image Layer",
                });
            }
            let new_id = allocate_unique_cutout_layer_id(&target.layer_id, &page.layers);
            let new_layer = Layer {
                id: new_id.clone(),
                name: target_layer.name.clone(),
                visible: true,
                locked: false,
                opacity: target_layer.opacity,
                transform: target_layer.transform,
                content: LayerKind::Image {
                    media_id: imported_asset_id.to_string(),
                },
            };
            let cmd = ProtoCommand::AddLayer {
                composition_id: target.composition_id.clone(),
                page_id: target.page_id.clone(),
                layer: new_layer,
                index: Some(target_idx.saturating_add(1)),
            };
            Ok((
                format!(
                    "Add cutout layer above `{}` via `{tool_id}`",
                    target.layer_id
                ),
                vec![cmd],
                Some(new_id),
            ))
        }
    }
}

fn clean_f32_json_value(value: f32) -> Value {
    let formatted = format!("{value}");
    if let Ok(num) = serde_json::from_str::<serde_json::Number>(&formatted) {
        return Value::Number(num);
    }
    serde_json::Number::from_f64(f64::from(value))
        .map_or_else(|| Value::String(formatted), Value::Number)
}

fn sanitize_audio_synth_error(err: DaemonError, sanitized: String) -> DaemonError {
    match err {
        DaemonError::InvalidMediaToolRequest { .. }
        | DaemonError::InvalidSecretRequest { .. }
        | DaemonError::MissingSecretReference { .. }
        | DaemonError::MediaToolTimeout { .. }
        | DaemonError::MediaToolOutputTooLarge { .. }
        | DaemonError::PayloadTooLarge { .. }
        | DaemonError::TooManyActiveMediaJobs { .. }
        | DaemonError::Doc(_)
        | DaemonError::Proto(_)
        | DaemonError::Engine(_)
        | DaemonError::Media(_)
        | DaemonError::Plugin(_) => err,
        _ => DaemonError::Transport { reason: sanitized },
    }
}

fn allocate_unique_voiceover_track_id(existing: &[AudioTrack]) -> String {
    for n in 1u64..=10_000 {
        let candidate = format!("audio-voiceover-{n}");
        if !existing.iter().any(|t| t.id == candidate) {
            return candidate;
        }
    }
    format!(
        "audio-voiceover-{}",
        TEMP_ARTIFACT_COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

fn allocate_unique_audio_clip_id(existing: &[AudioTrack], asset_id: &str) -> String {
    let base = format!("clip-{asset_id}");
    let exists = |id: &str| {
        existing
            .iter()
            .any(|t| t.clips.iter().any(|c| c.id == id))
    };
    if !exists(&base) {
        return base;
    }
    for n in 1u64..=10_000 {
        let candidate = format!("{base}-{n}");
        if !exists(&candidate) {
            return candidate;
        }
    }
    format!(
        "clip-vo-{}",
        TEMP_ARTIFACT_COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

/// Validates requested `audio_synth` timeline placement against `project` before invoking an
/// external TTS binary or cloud provider so invalid targets fail fast without side effects.
pub(crate) fn precheck_audio_synth_placement(
    project: &zonda_doc::Project,
    request: &AudioSynthRequest,
) -> Result<(), DaemonError> {
    let Some(deliv_id) = request.deliverable_id.as_deref() else {
        return Ok(());
    };
    let deliverable = project.deliverables.get(deliv_id).ok_or_else(|| {
        DaemonError::Doc(DocError::MissingReference {
            kind: "deliverable",
            id: deliv_id.to_string(),
        })
    })?;
    let composition = project
        .compositions
        .get(&deliverable.composition_id)
        .ok_or_else(|| {
            DaemonError::Doc(DocError::MissingReference {
                kind: "composition",
                id: deliverable.composition_id.clone(),
            })
        })?;
    let timeline = match &composition.body {
        CompositionKind::Timed { timeline } => timeline,
        CompositionKind::Static { .. } => {
            return Err(DaemonError::InvalidMediaToolRequest {
                reason: "audio_synth timeline placement requires a timed Composition",
            });
        }
    };
    let start = request.timeline_start_ticks.unwrap_or(Ticks::ZERO);
    if start < Ticks::ZERO || start >= timeline.duration {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "audio_synth timeline_start_ticks must lie within the Composition timeline duration",
        });
    }
    let existing_tracks = project.audio_tracks(&composition.id);
    let creates_new_track = match request.track_id.as_deref() {
        Some(tid) => !existing_tracks.iter().any(|t| t.id == tid),
        None => true,
    };
    if creates_new_track && existing_tracks.len() >= MAX_AUDIO_TRACKS {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "composition already reached MAX_AUDIO_TRACKS",
        });
    }
    Ok(())
}

/// Executes the full `audio_synth` workflow via `MediaJobManager`: validates request, resolves
/// inline text or canonical `docs/*.md` Copy Doc, pre-validates optional timeline placement,
/// runs the configured `AudioSynth` Media Tool (subprocess or `HttpAsync`), probes exact audio
/// duration in `zonda-time::Ticks`, imports non-destructively into `<project>/assets/` with
/// sanitized provenance, and commits Smart Media + optional `AudioTrack`/`AudioClip` placement
/// in a single atomic, undoable `zonda-proto` Transaction.
pub(crate) async fn run_audio_synth_for_state(
    state: &AppState,
    project_dir: &str,
    request: AudioSynthRequest,
    config_dir: Option<&str>,
    turn_context: Option<TurnSnapshotContext>,
) -> Result<AudioSynthResponse, DaemonError> {
    request.validate()?;

    // Open/resolve canonical project directory and read any referenced Copy Doc with an explicit
    // `MAX_AUDIO_SYNTH_TEXT_BYTES` pre-read ceiling on a blocking thread BEFORE acquiring
    // `registry_lock` so large `docs/*.md` files cannot amplify memory or stall other requests.
    let (canonical_dir, session_lock) = state.get_or_open_session(project_dir).await?;
    let (resolved_text, source_copy_doc_path) = match (&request.text, &request.copy_doc_path) {
        (Some(inline), None) => (inline.clone(), None),
        (None, Some(rel_path)) => {
            let normalized = zonda_doc::validate_copy_doc_path(rel_path)?;
            let dir_for_read = canonical_dir.clone();
            let norm_for_read = normalized.clone();
            let content = tokio::task::spawn_blocking(move || -> Result<String, DaemonError> {
                let resolved_path = zonda_doc::resolve_copy_doc_path(&dir_for_read, &norm_for_read)?;
                let limits = zonda_doc::ParseLimits {
                    max_bytes: MAX_AUDIO_SYNTH_TEXT_BYTES,
                    max_depth: zonda_doc::DEFAULT_MAX_JSON_DEPTH,
                };
                let bytes = zonda_doc::read_bounded_file(&resolved_path, limits)?;
                let text = std::str::from_utf8(&bytes)
                    .map_err(|source| DaemonError::InvalidUtf8 { source })?;
                if text.trim().is_empty() {
                    return Err(DaemonError::InvalidMediaToolRequest {
                        reason: "Copy Doc is empty and cannot be synthesized to voiceover audio",
                    });
                }
                if text.contains('\0') {
                    return Err(DaemonError::InvalidMediaToolRequest {
                        reason: "Copy Doc content cannot contain NUL bytes",
                    });
                }
                Ok(text.to_string())
            })
            .await
            .map_err(|err| DaemonError::Transport {
                reason: format!("Copy Doc read task failed: {err}"),
            })??;
            (content, Some(normalized))
        }
        _ => {
            return Err(DaemonError::InvalidMediaToolRequest {
                reason: "exactly one of `text` or `copy_doc_path` is required",
            });
        }
    };

    let completion_rx = {
        // Coordinate job registration with `delete_project_tool` under `registry_lock`.
        let _reg_guard = state.registry_lock.lock().await;
        let cfg_dir = match config_dir {
            Some(raw) => state.resolve_effective_config_dir(Some(raw))?,
            None => state.resolve_project_plugin_config_dir(&canonical_dir).await?,
        };
        let registry = state
            .get_or_load_plugins(&cfg_dir, Some(&canonical_dir))
            .await?;

        let resolved_tool = match request.tool_id.as_deref() {
            Some(tid) => {
                let found = registry.media_tool(tid).cloned().ok_or_else(|| {
                    zonda_plugin::PluginError::ToolNotFound {
                        tool_id: tid.to_string(),
                    }
                })?;
                if found.tool.kind != MediaToolKind::AudioSynth {
                    return Err(DaemonError::InvalidMediaToolRequest {
                        reason: "specified media tool is not of kind `audio_synth`",
                    });
                }
                found.tool
            }
            None => {
                let mut candidates: Vec<&zonda_plugin::ResolvedMediaTool> = registry
                    .media_tools()
                    .into_iter()
                    .filter(|t| t.tool.kind == MediaToolKind::AudioSynth)
                    .collect();
                candidates.sort_by(|a, b| a.tool.id.cmp(&b.tool.id));
                candidates
                    .first()
                    .map(|t| t.tool.clone())
                    .ok_or(DaemonError::InvalidMediaToolRequest {
                        reason: "no `audio_synth` Media Tool plugin is configured",
                    })?
            }
        };

        {
            let mut session = session_lock.lock().await;
            state.reload_session_and_notify(&canonical_dir, &mut session)?;
            precheck_audio_synth_placement(session.engine.project(), &request)?;
        }

        let mut params = BTreeMap::new();
        params.insert("text".to_string(), Value::String(resolved_text));
        params.insert("language".to_string(), Value::String(request.language.clone()));
        params.insert(
            "voice_id".to_string(),
            Value::String(request.voice_id.clone().unwrap_or_default()),
        );
        params.insert(
            "speed".to_string(),
            clean_f32_json_value(request.speed.unwrap_or(1.0)),
        );

        let spec = AudioSynthJobSpec {
            request,
            source_copy_doc_path,
            turn_context,
        };

        let (_job_resp, rx) = state.media_jobs.start_audio_synth_job(
            state.clone(),
            canonical_dir,
            cfg_dir,
            resolved_tool,
            params,
            spec,
        )?;
        rx
    };

    completion_rx.await.map_err(|_| DaemonError::Transport {
        reason: "audio_synth job terminated without returning a result".to_string(),
    })?
}

async fn import_and_commit_audio_synth_artifact(
    ctx: &MediaJobRunContext,
    tool: &MediaToolManifest,
    backend_kind: MediaToolBackendKind,
    spec: &AudioSynthJobSpec,
    redactions: &[String],
    temp_artifact_path: &Path,
) -> Result<AudioSynthResponse, DaemonError> {
    let ext = temp_artifact_path
        .extension()
        .and_then(|e| e.to_str())
        .filter(|e| is_supported_audio_synth_extension(e))
        .ok_or(DaemonError::InvalidMediaToolRequest {
            reason: "audio_synth output file extension must be one of wav, mp3, flac, m4a, ogg",
        })?
        .to_ascii_lowercase();

    // Validate and probe audio duration in exact `zonda-time::Ticks` BEFORE touching `assets/`.
    let probe_path = temp_artifact_path.to_path_buf();
    let probed = tokio::task::spawn_blocking(move || probe_audio(&probe_path))
        .await
        .map_err(|err| DaemonError::Transport {
            reason: format!("audio probe task failed: {err}"),
        })?
        .map_err(DaemonError::Media)?;
    if probed.duration <= Ticks::ZERO {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "probed synthesized audio has zero or negative duration",
        });
    }
    let duration_ticks = probed.duration;

    let raw_dir = ctx.canonical_dir.to_string_lossy();
    let (canonical_dir, session_lock) = ctx.state.get_or_open_session(&raw_dir).await?;
    let mut session = session_lock.lock().await;
    ctx.state
        .reload_session_and_notify(&canonical_dir, &mut session)?;

    // Re-validate placement under lock before copying into `<project>/assets/`.
    precheck_audio_synth_placement(session.engine.project(), &spec.request)?;

    let asset_id = allocate_unique_generated_asset_id(&tool.id, &session.engine.project().media);
    let asset_file_name = format!("{asset_id}.{ext}");

    let (mut imported, newly_created_asset) = import_generated_media_with_rollback(
        &canonical_dir,
        temp_artifact_path,
        asset_id,
        asset_file_name,
    )
    .await?;

    if imported.kind != MediaKind::Audio {
        if let Some(created) = newly_created_asset.as_deref() {
            rollback_imported_asset_file(&canonical_dir, created);
        }
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "synthesized artifact was not classified as audio SmartMedia",
        });
    }
    imported.duration = Some(duration_ticks);

    struct PlacementMeta {
        deliverable_id: String,
        composition_id: String,
        track_id: String,
        clip_id: String,
    }

    let build_tx = || -> Result<(Transaction, Option<PlacementMeta>), DaemonError> {
        let project = session.engine.project();
        let sanitized_params = build_audio_synth_provenance_params(
            &spec.request,
            spec.source_copy_doc_path.as_deref(),
            duration_ticks,
            redactions,
        );

        let prov_cmd = build_provenance_ext_command(
            project,
            &imported,
            tool,
            backend_kind,
            sanitized_params,
        )?;

        let mut commands = vec![
            ProtoCommand::AddSmartMedia {
                media: imported.clone(),
            },
            prov_cmd,
        ];

        let placement_meta = if let Some(deliv_id) = spec.request.deliverable_id.as_deref() {
            let deliverable = project.deliverables.get(deliv_id).ok_or_else(|| {
                DaemonError::Doc(DocError::MissingReference {
                    kind: "deliverable",
                    id: deliv_id.to_string(),
                })
            })?;
            let composition = project
                .compositions
                .get(&deliverable.composition_id)
                .ok_or_else(|| {
                    DaemonError::Doc(DocError::MissingReference {
                        kind: "composition",
                        id: deliverable.composition_id.clone(),
                    })
                })?;
            let timeline = match &composition.body {
                CompositionKind::Timed { timeline } => timeline,
                CompositionKind::Static { .. } => {
                    return Err(DaemonError::InvalidMediaToolRequest {
                        reason: "audio_synth timeline placement requires a timed Composition",
                    });
                }
            };

            let start = spec.request.timeline_start_ticks.unwrap_or(Ticks::ZERO);
            let end = start.checked_add(duration_ticks).map_err(|_| {
                DaemonError::InvalidMediaToolRequest {
                    reason: "audio clip end tick overflow",
                }
            })?;
            if end > timeline.duration {
                return Err(DaemonError::InvalidMediaToolRequest {
                    reason: "synthesized audio clip exceeds Composition timeline duration",
                });
            }

            let existing_tracks = project.audio_tracks(&composition.id);
            let clip_id = allocate_unique_audio_clip_id(existing_tracks, &imported.id);
            let clip_name = format!("Voiceover ({})", spec.request.language);
            let clip = AudioClip {
                id: clip_id.clone(),
                name: clip_name,
                media_id: imported.id.clone(),
                timeline_in: start,
                duration: duration_ticks,
                source_in: Ticks::ZERO,
                playback_rate: Rational::ONE,
                gain: 1.0,
                muted: false,
            };

            let resolved_track_id = match spec.request.track_id.as_deref() {
                Some(tid) if existing_tracks.iter().any(|t| t.id == tid) => {
                    commands.push(ProtoCommand::AddAudioClip {
                        composition_id: composition.id.clone(),
                        track_id: tid.to_string(),
                        clip,
                    });
                    tid.to_string()
                }
                Some(new_tid) => {
                    commands.push(ProtoCommand::AddAudioTrack {
                        composition_id: composition.id.clone(),
                        track: AudioTrack {
                            id: new_tid.to_string(),
                            name: "Voiceover".to_string(),
                            gain: 1.0,
                            muted: false,
                            clips: vec![clip],
                        },
                        index: None,
                    });
                    new_tid.to_string()
                }
                None => {
                    let auto_tid = allocate_unique_voiceover_track_id(existing_tracks);
                    commands.push(ProtoCommand::AddAudioTrack {
                        composition_id: composition.id.clone(),
                        track: AudioTrack {
                            id: auto_tid.clone(),
                            name: "Voiceover".to_string(),
                            gain: 1.0,
                            muted: false,
                            clips: vec![clip],
                        },
                        index: None,
                    });
                    auto_tid
                }
            };

            Some(PlacementMeta {
                deliverable_id: deliv_id.to_string(),
                composition_id: composition.id.clone(),
                track_id: resolved_track_id,
                clip_id,
            })
        } else {
            None
        };

        let tx = Transaction::new(
            format!("Synthesize voiceover `{}` via `{}`", imported.id, tool.id),
            commands,
        )
        .map_err(DaemonError::Proto)?;
        Ok((tx, placement_meta))
    };

    let (tx, placement_meta) = match build_tx() {
        Ok(pair) => pair,
        Err(err) => {
            if let Some(created) = newly_created_asset.as_deref() {
                rollback_imported_asset_file(&canonical_dir, created);
            }
            return Err(err);
        }
    };

    let diff = match commit_with_turn_context(
        &ctx.state,
        &canonical_dir,
        &mut session,
        tx,
        spec.turn_context.as_ref(),
    )
    .await
    {
        Ok(diff) => diff,
        Err(err) => {
            if let Some(created) = newly_created_asset.as_deref() {
                rollback_imported_asset_file(&canonical_dir, created);
            }
            return Err(err);
        }
    };

    let result = AudioSynthResult {
        job_id: ctx.job_id.as_str().to_string(),
        tool_id: tool.id.clone(),
        asset_id: imported.id,
        relative_path: imported.asset_path,
        duration_ticks,
        deliverable_id: placement_meta.as_ref().map(|p| p.deliverable_id.clone()),
        composition_id: placement_meta.as_ref().map(|p| p.composition_id.clone()),
        track_id: placement_meta.as_ref().map(|p| p.track_id.clone()),
        clip_id: placement_meta.as_ref().map(|p| p.clip_id.clone()),
    };
    result.validate()?;

    Ok(AudioSynthResponse {
        project_dir: canonical_dir.to_string_lossy().into_owned(),
        result,
        base_revision: diff.base_revision,
        revision: diff.revision,
        diff,
    })
}

fn find_static_layer<'a>(
    project: &'a zonda_doc::Project,
    composition_id: &str,
    page_id: &str,
    layer_id: &str,
) -> Option<&'a Layer> {
    let comp = project.compositions.get(composition_id)?;
    let CompositionKind::Static { pages } = &comp.body else {
        return None;
    };
    let page = pages.iter().find(|p| p.id == page_id)?;
    page.layers.iter().find(|l| l.id == layer_id)
}

fn allocate_unique_inpaint_layer_id(base_layer_id: &str, existing: &[Layer]) -> String {
    for attempt in 1u64..=10_000 {
        let mut nonce = [0u8; 4];
        let _ = getrandom::fill(&mut nonce);
        let hex = u32::from_le_bytes(nonce);
        let candidate = format!("{base_layer_id}-inpaint-{attempt}-{hex:08x}");
        if !existing.iter().any(|l| l.id == candidate) {
            return candidate;
        }
    }
    format!(
        "{base_layer_id}-inpaint-{}",
        TEMP_ARTIFACT_COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

fn allocate_unique_generated_asset_id(
    tool_id: &str,
    existing: &BTreeMap<String, SmartMedia>,
) -> String {
    let mut slug = String::new();
    for ch in tool_id.chars() {
        if slug.len() >= 24 {
            break;
        }
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_matches('-');
    let slug = if slug.is_empty() { "tool" } else { slug };

    for attempt in 1u64..=10_000 {
        let mut nonce = [0u8; 4];
        let _ = getrandom::fill(&mut nonce);
        let hex = u32::from_le_bytes(nonce);
        let candidate = format!("gen-{slug}-{attempt}-{hex:08x}");
        if !existing.contains_key(&candidate) {
            return candidate;
        }
    }
    format!("gen-{slug}-{}", TEMP_ARTIFACT_COUNTER.fetch_add(1, Ordering::Relaxed))
}

fn sanitize_provenance_params(
    params: &BTreeMap<String, Value>,
    redactions: &[String],
) -> BTreeMap<String, Value> {
    let mut out = BTreeMap::new();
    for (k, v) in params {
        if is_sensitive_key_name(k) {
            continue;
        }
        out.insert(k.clone(), sanitize_json_value(v, redactions, 0));
    }
    out
}

fn sanitize_json_value(value: &Value, redactions: &[String], depth: usize) -> Value {
    if depth > 16 {
        return Value::String("[TRUNCATED]".to_string());
    }
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => value.clone(),
        Value::String(s) => {
            if s.contains("${secret:") || s.contains("${env:") {
                Value::String("[REDACTED]".to_string())
            } else {
                Value::String(redact_secrets_in_text(s, redactions))
            }
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|i| sanitize_json_value(i, redactions, depth + 1))
                .collect(),
        ),
        Value::Object(map) => {
            let mut next = serde_json::Map::new();
            for (k, v) in map {
                if !is_sensitive_key_name(k) {
                    next.insert(k.clone(), sanitize_json_value(v, redactions, depth + 1));
                }
            }
            Value::Object(next)
        }
    }
}

fn push_unique_redactions(redactions: &mut Vec<String>, secrets: Vec<String>) {
    for secret in secrets {
        if !redactions.contains(&secret) {
            redactions.push(secret);
        }
    }
}

fn json_escaped_str_len(s: &str) -> usize {
    let mut total = 0usize;
    for b in s.bytes() {
        let escaped = match b {
            b'"' | b'\\' | b'\x08' | b'\x0c' | b'\n' | b'\r' | b'\t' => 2,
            0x00..=0x1f => 6,
            _ => 1,
        };
        total = total.saturating_add(escaped);
    }
    total
}

fn consume_byte_budget(
    budget: &mut usize,
    bytes: usize,
    reason: &'static str,
) -> Result<(), DaemonError> {
    if bytes > *budget {
        return Err(DaemonError::InvalidMediaToolRequest { reason });
    }
    *budget -= bytes;
    Ok(())
}

fn account_json_value_bytes(
    val: &Value,
    budget: &mut usize,
    depth: usize,
    reason: &'static str,
) -> Result<(), DaemonError> {
    if depth > 32 {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "body_template nesting depth exceeded",
        });
    }
    match val {
        Value::Null => consume_byte_budget(budget, 4, reason),
        Value::Bool(b) => consume_byte_budget(budget, if *b { 4 } else { 5 }, reason),
        Value::Number(n) => consume_byte_budget(budget, n.to_string().len(), reason),
        Value::String(s) => {
            consume_byte_budget(budget, json_escaped_str_len(s).saturating_add(2), reason)
        }
        Value::Array(items) => {
            consume_byte_budget(budget, items.len().saturating_add(2), reason)?;
            for item in items {
                account_json_value_bytes(item, budget, depth + 1, reason)?;
            }
            Ok(())
        }
        Value::Object(map) => {
            consume_byte_budget(budget, 2, reason)?;
            for (k, v) in map {
                consume_byte_budget(budget, json_escaped_str_len(k).saturating_add(4), reason)?;
                account_json_value_bytes(v, budget, depth + 1, reason)?;
            }
            Ok(())
        }
    }
}

fn format_json_scalar_bounded(
    val: &Value,
    max_bytes: usize,
    reason: &'static str,
) -> Result<String, DaemonError> {
    match val {
        Value::String(s) => {
            if s.len() > max_bytes {
                return Err(DaemonError::InvalidMediaToolRequest { reason });
            }
            Ok(s.clone())
        }
        Value::Number(n) => {
            let s = n.to_string();
            if s.len() > max_bytes {
                return Err(DaemonError::InvalidMediaToolRequest { reason });
            }
            Ok(s)
        }
        Value::Bool(b) => {
            let s = if *b { "true" } else { "false" };
            if s.len() > max_bytes {
                return Err(DaemonError::InvalidMediaToolRequest { reason });
            }
            Ok(s.to_string())
        }
        Value::Null => Ok(String::new()),
        Value::Array(_) | Value::Object(_) => {
            let mut probe = max_bytes;
            account_json_value_bytes(val, &mut probe, 0, reason)?;
            let serialized =
                serde_json::to_string(val).map_err(|source| DaemonError::MalformedJson { source })?;
            if serialized.len() > max_bytes {
                return Err(DaemonError::InvalidMediaToolRequest { reason });
            }
            Ok(serialized)
        }
    }
}

fn push_bounded_argv_chunk(
    arg: &mut OsString,
    chunk: &OsStr,
    arg_budget: &mut usize,
    total_budget: &mut usize,
) -> Result<(), DaemonError> {
    let len = chunk.len();
    consume_byte_budget(
        arg_budget,
        len,
        "rendered subprocess argument exceeds maximum byte length",
    )?;
    consume_byte_budget(
        total_budget,
        len,
        "rendered subprocess argv exceeds maximum total byte length",
    )?;
    arg.push(chunk);
    Ok(())
}

fn standalone_param_placeholder(raw: &str) -> Option<&str> {
    if raw.starts_with("${") {
        return None;
    }
    let key = raw.strip_prefix('{')?.strip_suffix('}')?;
    if key.is_empty() || key.contains('{') || key.contains('}') {
        return None;
    }
    Some(key)
}

fn push_joined_reference_paths(
    arg: &mut OsString,
    reference_paths: &[PathBuf],
    arg_budget: &mut usize,
    total_budget: &mut usize,
) -> Result<(), DaemonError> {
    for (idx, path) in reference_paths.iter().enumerate() {
        if idx > 0 {
            push_bounded_argv_chunk(arg, OsStr::new(","), arg_budget, total_budget)?;
        }
        push_bounded_argv_chunk(arg, path.as_os_str(), arg_budget, total_budget)?;
    }
    Ok(())
}

#[cfg(test)]
fn render_general_subprocess_argv(
    template: &[String],
    params: &BTreeMap<String, Value>,
    input_media_path: Option<&Path>,
    text_file_path: Option<&Path>,
    reference_paths: &[PathBuf],
    output_path: &Path,
) -> Result<Vec<OsString>, DaemonError> {
    render_general_subprocess_argv_with_video_refs(
        template,
        params,
        input_media_path,
        text_file_path,
        reference_paths,
        ResolvedVideoRefPaths::default(),
        output_path,
    )
}

fn render_general_subprocess_argv_with_video_refs(
    template: &[String],
    params: &BTreeMap<String, Value>,
    input_media_path: Option<&Path>,
    text_file_path: Option<&Path>,
    reference_paths: &[PathBuf],
    video_ref_paths: ResolvedVideoRefPaths<'_>,
    output_path: &Path,
) -> Result<Vec<OsString>, DaemonError> {
    validate_no_traversal(output_path)?;
    if let Some(inp) = input_media_path {
        validate_no_traversal(inp)?;
    }
    if let Some(tf) = text_file_path {
        validate_no_traversal(tf)?;
    }
    for ref_path in reference_paths {
        validate_no_traversal(ref_path)?;
    }
    if let Some(ref_img) = video_ref_paths.reference_image_path {
        validate_no_traversal(ref_img)?;
    }
    if let Some(end_img) = video_ref_paths.end_frame_path {
        validate_no_traversal(end_img)?;
    }

    let output_prefix = output_path.with_extension("");
    let mut total_budget = MAX_RENDERED_SUBPROCESS_TOTAL_ARGV_BYTES;
    let mut rendered = Vec::with_capacity(template.len());
    let mut idx = 0usize;
    while let Some(entry) = template.get(idx) {
        if entry.starts_with('-')
            && let Some(next_entry) = template.get(idx + 1)
            && let Some(param_name) = standalone_param_placeholder(next_entry)
        {
            let omit_optional = if param_name == "reference_paths" {
                reference_paths.is_empty()
            } else {
                !RESERVED_HOST_PATH_PLACEHOLDER_KEYS.contains(&param_name)
                    && !params.contains_key(param_name)
            };
            if omit_optional {
                idx += 2;
                continue;
            }
        }
        idx += 1;

        if entry.contains("${secret:") || entry.contains("${env:") {
            return Err(DaemonError::InvalidMediaToolRequest {
                reason: "${secret:...} and ${env:...} references are forbidden in subprocess args_template; pass them via backend.env",
            });
        }
        let mut arg_budget = MAX_RENDERED_SUBPROCESS_ARG_BYTES;
        if entry == "{output_path}" {
            let mut arg = OsString::new();
            push_bounded_argv_chunk(
                &mut arg,
                output_path.as_os_str(),
                &mut arg_budget,
                &mut total_budget,
            )?;
            rendered.push(arg);
            continue;
        }
        if entry == "{output_prefix}" {
            let mut arg = OsString::new();
            push_bounded_argv_chunk(
                &mut arg,
                output_prefix.as_os_str(),
                &mut arg_budget,
                &mut total_budget,
            )?;
            rendered.push(arg);
            continue;
        }
        if entry == "{text_file_path}" {
            let tf = text_file_path.ok_or(DaemonError::InvalidMediaToolRequest {
                reason: "tool args_template requires {text_file_path} but no text input file was prepared",
            })?;
            let mut arg = OsString::new();
            push_bounded_argv_chunk(
                &mut arg,
                tf.as_os_str(),
                &mut arg_budget,
                &mut total_budget,
            )?;
            rendered.push(arg);
            continue;
        }
        if entry == "{mask_path}" {
            let mask = video_ref_paths.mask_path.ok_or(DaemonError::InvalidMediaToolRequest {
                reason: "tool args_template requires {mask_path} but no inpaint mask was prepared",
            })?;
            let mut arg = OsString::new();
            push_bounded_argv_chunk(
                &mut arg,
                mask.as_os_str(),
                &mut arg_budget,
                &mut total_budget,
            )?;
            rendered.push(arg);
            continue;
        }
        if entry == "{input_path}" || entry == "{media_path}" || entry == "{input_image_path}" {
            let inp = input_media_path.ok_or(DaemonError::InvalidMediaToolRequest {
                reason: "tool args_template requires {input_path} / {input_image_path} but no media_id was provided",
            })?;
            let mut arg = OsString::new();
            push_bounded_argv_chunk(
                &mut arg,
                inp.as_os_str(),
                &mut arg_budget,
                &mut total_budget,
            )?;
            rendered.push(arg);
            continue;
        }
        if entry == "{reference_paths}" {
            if reference_paths.is_empty() {
                return Err(DaemonError::InvalidMediaToolRequest {
                    reason: "tool args_template requires {reference_paths} but no reference assets were provided",
                });
            }
            let mut arg = OsString::new();
            push_joined_reference_paths(&mut arg, reference_paths, &mut arg_budget, &mut total_budget)?;
            rendered.push(arg);
            continue;
        }
        if entry == "{reference_image_path}" {
            let mut arg = OsString::new();
            if let Some(ref_img) = video_ref_paths.reference_image_path {
                push_bounded_argv_chunk(
                    &mut arg,
                    ref_img.as_os_str(),
                    &mut arg_budget,
                    &mut total_budget,
                )?;
            }
            rendered.push(arg);
            continue;
        }
        if entry == "{end_frame_path}" {
            let mut arg = OsString::new();
            if let Some(end_img) = video_ref_paths.end_frame_path {
                push_bounded_argv_chunk(
                    &mut arg,
                    end_img.as_os_str(),
                    &mut arg_budget,
                    &mut total_budget,
                )?;
            }
            rendered.push(arg);
            continue;
        }

        let mut arg = OsString::new();
        let mut rest = entry.as_str();
        while let Some(open_idx) = rest.find('{') {
            let is_dollar_ref = open_idx > 0 && rest.as_bytes().get(open_idx - 1) == Some(&b'$');
            if is_dollar_ref {
                return Err(DaemonError::InvalidMediaToolRequest {
                    reason: "${secret:...} and ${env:...} references are forbidden in subprocess args_template; pass them via backend.env",
                });
            }
            if let Some(prefix) = rest.get(..open_idx) {
                push_bounded_argv_chunk(
                    &mut arg,
                    OsStr::new(prefix),
                    &mut arg_budget,
                    &mut total_budget,
                )?;
            }
            let after_open = rest.get(open_idx + 1..).unwrap_or("");
            let Some(close_rel) = after_open.find('}') else {
                return Err(DaemonError::InvalidMediaToolRequest {
                    reason: "unclosed placeholder in args_template",
                });
            };
            let key = after_open.get(..close_rel).unwrap_or("");
            match key {
                "output_path" => push_bounded_argv_chunk(
                    &mut arg,
                    output_path.as_os_str(),
                    &mut arg_budget,
                    &mut total_budget,
                )?,
                "output_prefix" => push_bounded_argv_chunk(
                    &mut arg,
                    output_prefix.as_os_str(),
                    &mut arg_budget,
                    &mut total_budget,
                )?,
                "text_file_path" => {
                    let tf = text_file_path.ok_or(DaemonError::InvalidMediaToolRequest {
                        reason: "tool args_template requires {text_file_path} but no text input file was prepared",
                    })?;
                    push_bounded_argv_chunk(
                        &mut arg,
                        tf.as_os_str(),
                        &mut arg_budget,
                        &mut total_budget,
                    )?;
                }
                "mask_path" => {
                    let mask =
                        video_ref_paths
                            .mask_path
                            .ok_or(DaemonError::InvalidMediaToolRequest {
                                reason: "tool args_template requires {mask_path} but no inpaint mask was prepared",
                            })?;
                    push_bounded_argv_chunk(
                        &mut arg,
                        mask.as_os_str(),
                        &mut arg_budget,
                        &mut total_budget,
                    )?;
                }
                "input_path" | "media_path" | "input_image_path" => {
                    let inp = input_media_path.ok_or(DaemonError::InvalidMediaToolRequest {
                        reason: "tool args_template requires {input_path} / {input_image_path} but no media_id was provided",
                    })?;
                    push_bounded_argv_chunk(
                        &mut arg,
                        inp.as_os_str(),
                        &mut arg_budget,
                        &mut total_budget,
                    )?;
                }
                "reference_paths" => {
                    if reference_paths.is_empty() {
                        return Err(DaemonError::InvalidMediaToolRequest {
                            reason: "tool args_template requires {reference_paths} but no reference assets were provided",
                        });
                    }
                    push_joined_reference_paths(
                        &mut arg,
                        reference_paths,
                        &mut arg_budget,
                        &mut total_budget,
                    )?;
                }
                "reference_image_path" => {
                    if let Some(ref_img) = video_ref_paths.reference_image_path {
                        push_bounded_argv_chunk(
                            &mut arg,
                            ref_img.as_os_str(),
                            &mut arg_budget,
                            &mut total_budget,
                        )?;
                    }
                }
                "end_frame_path" => {
                    if let Some(end_img) = video_ref_paths.end_frame_path {
                        push_bounded_argv_chunk(
                            &mut arg,
                            end_img.as_os_str(),
                            &mut arg_budget,
                            &mut total_budget,
                        )?;
                    }
                }
                other => {
                    if !RESERVED_HOST_PATH_PLACEHOLDER_KEYS.contains(&other)
                        && let Some(val) = params.get(other)
                    {
                        let max_piece = arg_budget.min(total_budget);
                        let formatted = format_json_scalar_bounded(
                            val,
                            max_piece,
                            "rendered subprocess argument exceeds maximum byte length",
                        )?;
                        if formatted.contains('\0') {
                            return Err(DaemonError::InvalidMediaToolRequest {
                                reason: "parameter value cannot contain NUL bytes",
                            });
                        }
                        push_bounded_argv_chunk(
                            &mut arg,
                            OsStr::new(&formatted),
                            &mut arg_budget,
                            &mut total_budget,
                        )?;
                    }
                }
            }
            rest = after_open.get(close_rel + 1..).unwrap_or("");
        }
        push_bounded_argv_chunk(
            &mut arg,
            OsStr::new(rest),
            &mut arg_budget,
            &mut total_budget,
        )?;
        rendered.push(arg);
    }
    Ok(rendered)
}

fn resolve_headers(
    headers: &BTreeMap<String, String>,
    secret_store: &UserSecretStore,
    redactions: &mut Vec<String>,
) -> Result<Vec<(String, String)>, DaemonError> {
    let mut env_lookup = |name: &str| env::var(name).ok();
    let mut out = Vec::with_capacity(headers.len());
    for (k, raw_v) in headers {
        let (resolved, secrets) =
            secret_store.resolve_template_tracking(raw_v, &mut env_lookup)?;
        if resolved.contains('\r') || resolved.contains('\n') || resolved.contains('\0') {
            return Err(DaemonError::InvalidMediaToolRequest {
                reason: "resolved HTTP header value contains forbidden CR/LF/NUL characters",
            });
        }
        push_unique_redactions(redactions, secrets);
        out.push((k.clone(), resolved));
    }
    Ok(out)
}

#[cfg(test)]
fn render_body_template_with_budget(
    template: &Value,
    params: &BTreeMap<String, Value>,
    secret_store: &UserSecretStore,
    redactions: &mut Vec<String>,
    max_body_bytes: usize,
) -> Result<Value, DaemonError> {
    render_body_template_with_budget_and_video_refs(
        template,
        params,
        ResolvedVideoRefPaths::default(),
        secret_store,
        redactions,
        max_body_bytes,
    )
}

fn render_body_template_with_budget_and_video_refs(
    template: &Value,
    params: &BTreeMap<String, Value>,
    video_ref_paths: ResolvedVideoRefPaths<'_>,
    secret_store: &UserSecretStore,
    redactions: &mut Vec<String>,
    max_body_bytes: usize,
) -> Result<Value, DaemonError> {
    let mut budget = max_body_bytes;
    render_body_template_inner(
        template,
        params,
        video_ref_paths,
        secret_store,
        redactions,
        0,
        &mut budget,
    )
}

fn render_body_template_inner(
    template: &Value,
    params: &BTreeMap<String, Value>,
    video_ref_paths: ResolvedVideoRefPaths<'_>,
    secret_store: &UserSecretStore,
    redactions: &mut Vec<String>,
    depth: usize,
    budget: &mut usize,
) -> Result<Value, DaemonError> {
    const BODY_LIMIT_ERR: &str = "rendered HTTP body template exceeds maximum allowed byte size";

    if depth > 32 {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "body_template nesting depth exceeded",
        });
    }
    match template {
        Value::Null | Value::Bool(_) | Value::Number(_) => {
            account_json_value_bytes(template, budget, depth, BODY_LIMIT_ERR)?;
            Ok(template.clone())
        }
        Value::String(s) => {
            // Exact standalone `{param}` preserves typed JSON values (numbers, booleans, arrays, objects).
            if let Some(param_name) = standalone_param_placeholder(s) {
                if param_name == "reference_image_path" {
                    if let Some(ref_img) = video_ref_paths.reference_image_path {
                        let val = Value::String(ref_img.to_string_lossy().into_owned());
                        account_json_value_bytes(&val, budget, depth, BODY_LIMIT_ERR)?;
                        return Ok(val);
                    }
                } else if param_name == "end_frame_path" {
                    if let Some(end_img) = video_ref_paths.end_frame_path {
                        let val = Value::String(end_img.to_string_lossy().into_owned());
                        account_json_value_bytes(&val, budget, depth, BODY_LIMIT_ERR)?;
                        return Ok(val);
                    }
                } else if param_name == "input_image_path" {
                    if let Some(inp_img) = video_ref_paths.input_image_path {
                        let val = Value::String(inp_img.to_string_lossy().into_owned());
                        account_json_value_bytes(&val, budget, depth, BODY_LIMIT_ERR)?;
                        return Ok(val);
                    }
                } else if param_name == "mask_path" {
                    if let Some(mask_p) = video_ref_paths.mask_path {
                        let val = Value::String(mask_p.to_string_lossy().into_owned());
                        account_json_value_bytes(&val, budget, depth, BODY_LIMIT_ERR)?;
                        return Ok(val);
                    }
                } else if !RESERVED_HOST_PATH_PLACEHOLDER_KEYS.contains(&param_name)
                    && let Some(val) = params.get(param_name)
                {
                    account_json_value_bytes(val, budget, depth, BODY_LIMIT_ERR)?;
                    return Ok(val.clone());
                }
            }

            // Single left-to-right pass resolves `${secret:...}` / `${env:...}` and `{param}`
            // without ever re-scanning resolved secret or parameter values.
            consume_byte_budget(budget, 2, BODY_LIMIT_ERR)?;
            let mut env_lookup = |name: &str| env::var(name).ok();
            let mut out = String::with_capacity(s.len().min(*budget));
            let mut rest = s.as_str();
            while let Some(open) = rest.find('{') {
                let is_dollar_ref = open > 0 && rest.as_bytes().get(open - 1) == Some(&b'$');
                let prefix_end = if is_dollar_ref { open - 1 } else { open };
                if let Some(prefix) = rest.get(..prefix_end) {
                    consume_byte_budget(budget, json_escaped_str_len(prefix), BODY_LIMIT_ERR)?;
                    out.push_str(prefix);
                }
                let after = rest.get(open + 1..).unwrap_or("");
                let Some(close) = after.find('}') else {
                    if is_dollar_ref {
                        return Err(DaemonError::InvalidSecretRequest {
                            reason: "unclosed `${...}` reference in template",
                        });
                    }
                    consume_byte_budget(budget, 1, BODY_LIMIT_ERR)?;
                    out.push('{');
                    rest = after;
                    continue;
                };
                let key = after.get(..close).unwrap_or("");
                if is_dollar_ref {
                    let raw_ref = format!("${{{key}}}");
                    let (resolved, secrets) =
                        secret_store.resolve_template_tracking(&raw_ref, &mut env_lookup)?;
                    push_unique_redactions(redactions, secrets);
                    consume_byte_budget(budget, json_escaped_str_len(&resolved), BODY_LIMIT_ERR)?;
                    out.push_str(&resolved);
                } else if key == "reference_image_path" {
                    if let Some(ref_img) = video_ref_paths.reference_image_path {
                        let ref_str = ref_img.to_string_lossy();
                        consume_byte_budget(budget, json_escaped_str_len(&ref_str), BODY_LIMIT_ERR)?;
                        out.push_str(&ref_str);
                    }
                } else if key == "end_frame_path" {
                    if let Some(end_img) = video_ref_paths.end_frame_path {
                        let end_str = end_img.to_string_lossy();
                        consume_byte_budget(budget, json_escaped_str_len(&end_str), BODY_LIMIT_ERR)?;
                        out.push_str(&end_str);
                    }
                } else if key == "input_image_path" {
                    if let Some(inp_img) = video_ref_paths.input_image_path {
                        let inp_str = inp_img.to_string_lossy();
                        consume_byte_budget(budget, json_escaped_str_len(&inp_str), BODY_LIMIT_ERR)?;
                        out.push_str(&inp_str);
                    }
                } else if key == "mask_path" {
                    if let Some(mask_p) = video_ref_paths.mask_path {
                        let mask_str = mask_p.to_string_lossy();
                        consume_byte_budget(
                            budget,
                            json_escaped_str_len(&mask_str),
                            BODY_LIMIT_ERR,
                        )?;
                        out.push_str(&mask_str);
                    }
                } else if !RESERVED_HOST_PATH_PLACEHOLDER_KEYS.contains(&key)
                    && let Some(val) = params.get(key)
                {
                    if let Value::String(param_str) = val {
                        consume_byte_budget(
                            budget,
                            json_escaped_str_len(param_str),
                            BODY_LIMIT_ERR,
                        )?;
                        out.push_str(param_str);
                    } else {
                        let formatted = format_json_scalar_bounded(val, *budget, BODY_LIMIT_ERR)?;
                        consume_byte_budget(
                            budget,
                            json_escaped_str_len(&formatted),
                            BODY_LIMIT_ERR,
                        )?;
                        out.push_str(&formatted);
                    }
                }
                rest = after.get(close + 1..).unwrap_or("");
            }
            consume_byte_budget(budget, json_escaped_str_len(rest), BODY_LIMIT_ERR)?;
            out.push_str(rest);
            Ok(Value::String(out))
        }
        Value::Array(items) => {
            consume_byte_budget(budget, items.len().saturating_add(2), BODY_LIMIT_ERR)?;
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(render_body_template_inner(
                    item,
                    params,
                    video_ref_paths,
                    secret_store,
                    redactions,
                    depth + 1,
                    budget,
                )?);
            }
            Ok(Value::Array(out))
        }
        Value::Object(map) => {
            consume_byte_budget(budget, 2, BODY_LIMIT_ERR)?;
            let mut out = serde_json::Map::with_capacity(map.len());
            for (k, v) in map {
                if let Value::String(raw_val) = v
                    && let Some(param_name) = standalone_param_placeholder(raw_val)
                {
                    let omit = match param_name {
                        "reference_image_path" => video_ref_paths.reference_image_path.is_none(),
                        "end_frame_path" => video_ref_paths.end_frame_path.is_none(),
                        _ => !params.contains_key(param_name),
                    };
                    if omit {
                        continue;
                    }
                }
                consume_byte_budget(
                    budget,
                    json_escaped_str_len(k).saturating_add(4),
                    BODY_LIMIT_ERR,
                )?;
                out.insert(
                    k.clone(),
                    render_body_template_inner(
                        v,
                        params,
                        video_ref_paths,
                        secret_store,
                        redactions,
                        depth + 1,
                        budget,
                    )?,
                );
            }
            Ok(Value::Object(out))
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HttpUrlMode {
    ManifestEndpoint,
    /// A poll endpoint with the provider's `{job_id}` filled in. Its literal text passed the
    /// credential check when the manifest loaded; an id that resembles a key must not fail a job
    /// that was already submitted.
    PollWithJobId,
    PresignedDownload,
}

enum HttpTransferOutcome {
    Body(Vec<u8>),
    Cancelled,
}

async fn wait_for_cancel(cancel_rx: &mut watch::Receiver<bool>) {
    if *cancel_rx.borrow() {
        return;
    }
    loop {
        if cancel_rx.changed().await.is_err() {
            return;
        }
        if *cancel_rx.borrow() {
            return;
        }
    }
}

struct AbortOnDrop(JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn resolve_validated_socket_addr(
    host: &str,
    port: u16,
    policy: HttpEndpointPolicy,
) -> Result<SocketAddr, DaemonError> {
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host, port))
        .await
        .map_err(|err| DaemonError::Transport {
            reason: format!("DNS resolution failed for `{host}`: {err}"),
        })?
        .collect();
    if addrs.is_empty() {
        return Err(DaemonError::Transport {
            reason: format!("DNS resolution returned zero addresses for `{host}`"),
        });
    }
    for addr in &addrs {
        if is_forbidden_endpoint_ip(addr.ip(), policy) {
            return Err(DaemonError::InvalidMediaToolRequest {
                reason: "resolved endpoint IP address is blocked by SSRF policy",
            });
        }
    }
    addrs.into_iter().next().ok_or_else(|| DaemonError::Transport {
        reason: "no validated socket address available".to_string(),
    })
}

#[allow(clippy::too_many_arguments)]
async fn send_bounded_http_request(
    url: &str,
    url_mode: HttpUrlMode,
    method: HttpMethod,
    headers: &[(String, String)],
    body: Option<Vec<u8>>,
    timeout: Duration,
    max_response_bytes: usize,
    policy: HttpEndpointPolicy,
    cancel_rx: watch::Receiver<bool>,
) -> Result<HttpTransferOutcome, DaemonError> {
    send_bounded_http_request_with_tls(
        url,
        url_mode,
        method,
        headers,
        body,
        timeout,
        max_response_bytes,
        policy,
        cancel_rx,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn send_bounded_http_request_with_tls(
    url: &str,
    url_mode: HttpUrlMode,
    method: HttpMethod,
    headers: &[(String, String)],
    body: Option<Vec<u8>>,
    timeout: Duration,
    max_response_bytes: usize,
    policy: HttpEndpointPolicy,
    mut cancel_rx: watch::Receiver<bool>,
    custom_tls_config: Option<Arc<rustls::ClientConfig>>,
) -> Result<HttpTransferOutcome, DaemonError> {
    if *cancel_rx.borrow() {
        return Ok(HttpTransferOutcome::Cancelled);
    }
    let parsed = match url_mode {
        HttpUrlMode::ManifestEndpoint => parse_validated_http_endpoint_url(url, policy)?,
        HttpUrlMode::PollWithJobId | HttpUrlMode::PresignedDownload => {
            parse_validated_download_url(url, policy)?
        }
    };

    let transfer_fut = async move {
        let validated_addr =
            resolve_validated_socket_addr(&parsed.host, parsed.port, policy).await?;
        if parsed.is_https {
            let tls_cfg = match custom_tls_config {
                Some(cfg) => cfg,
                None => shared_tls_client_config()?,
            };
            let tls_stream = connect_async_tls(validated_addr, &parsed.host, tls_cfg).await?;
            send_hyper_on_io(tls_stream, &parsed, method, headers, body, max_response_bytes).await
        } else {
            let stream =
                TcpStream::connect(validated_addr)
                    .await
                    .map_err(|err| DaemonError::Transport {
                        reason: format!("HTTP connect failed: {err}"),
                    })?;
            send_hyper_on_io(stream, &parsed, method, headers, body, max_response_bytes).await
        }
    };

    tokio::select! {
        biased;
        () = wait_for_cancel(&mut cancel_rx) => Ok(HttpTransferOutcome::Cancelled),
        res = tokio::time::timeout(timeout, transfer_fut) => {
            match res {
                Ok(Ok(bytes)) => Ok(HttpTransferOutcome::Body(bytes)),
                Ok(Err(err)) => Err(err),
                Err(_) => Err(DaemonError::Transport {
                    reason: format!("HTTP request timed out after {} ms", timeout.as_millis()),
                }),
            }
        }
    }
}

async fn send_hyper_on_io<I>(
    io: I,
    parsed: &ParsedHttpEndpointUrl,
    method: HttpMethod,
    headers: &[(String, String)],
    body: Option<Vec<u8>>,
    max_response_bytes: usize,
) -> Result<Vec<u8>, DaemonError>
where
    I: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(io))
        .await
        .map_err(|err| DaemonError::Transport {
            reason: format!("HTTP handshake failed: {err}"),
        })?;
    let _conn_guard = AbortOnDrop(tokio::spawn(async move {
        let _ = conn.await;
    }));

    let http_method = match method {
        HttpMethod::Get => Method::GET,
        HttpMethod::Post => Method::POST,
        HttpMethod::Put => Method::PUT,
    };

    let mut builder = Request::builder()
        .method(http_method)
        .uri(&parsed.path_and_query)
        .header(HOST, &parsed.host_header);

    let has_content_type = headers
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("content-type"));
    if body.is_some() && !has_content_type {
        builder = builder.header(CONTENT_TYPE, "application/json");
    }

    for (name, val) in headers {
        let lower = name.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "host" | "content-length" | "transfer-encoding" | "connection"
        ) {
            return Err(DaemonError::InvalidMediaToolRequest {
                reason: "HTTP framing headers (Host, Content-Length, Transfer-Encoding, Connection) cannot be supplied by manifests",
            });
        }
        let h_name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| {
            DaemonError::InvalidMediaToolRequest {
                reason: "invalid HTTP header name",
            }
        })?;
        let h_val = HeaderValue::from_str(val).map_err(|_| {
            DaemonError::InvalidMediaToolRequest {
                reason: "invalid HTTP header value",
            }
        })?;
        builder = builder.header(h_name, h_val);
    }

    let req = builder
        .body(Full::new(Bytes::from(body.unwrap_or_default())))
        .map_err(|err| DaemonError::Transport {
            reason: format!("failed to build HTTP request: {err}"),
        })?;

    let resp = sender
        .send_request(req)
        .await
        .map_err(|err| DaemonError::Transport {
            reason: format!("HTTP request failed: {err}"),
        })?;
    let status = resp.status();

    let collected = Limited::new(resp.into_body(), max_response_bytes)
        .collect()
        .await
        .map_err(|err| {
            if err.is::<http_body_util::LengthLimitError>() {
                DaemonError::PayloadTooLarge {
                    actual: max_response_bytes.saturating_add(1),
                    max: max_response_bytes,
                }
            } else {
                DaemonError::Transport {
                    reason: format!("failed to read HTTP response body: {err}"),
                }
            }
        })?;
    let bytes = collected.to_bytes().to_vec();

    if !status.is_success() {
        let excerpt = String::from_utf8_lossy(
            bytes.get(..bytes.len().min(512)).unwrap_or(bytes.as_slice()),
        )
        .into_owned();
        return Err(DaemonError::HttpStatus {
            status: status.as_u16(),
            message: excerpt,
        });
    }
    Ok(bytes)
}

fn shared_tls_client_config() -> Result<Arc<rustls::ClientConfig>, DaemonError> {
    static TLS_CFG: OnceLock<Result<Arc<rustls::ClientConfig>, String>> = OnceLock::new();
    let res = TLS_CFG.get_or_init(|| {
        let mut roots = rustls::RootCertStore::empty();
        let native = rustls_native_certs::load_native_certs();
        for cert in native.certs {
            let _ = roots.add(cert);
        }
        if roots.is_empty() {
            let details = if native.errors.is_empty() {
                "no native root certificates found".to_string()
            } else {
                native
                    .errors
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("; ")
            };
            return Err(format!("TLS root certificate store is empty: {details}"));
        }
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let cfg = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| format!("TLS protocol config error: {e}"))?
            .with_root_certificates(roots)
            .with_no_client_auth();
        Ok(Arc::new(cfg))
    });
    match res {
        Ok(cfg) => Ok(Arc::clone(cfg)),
        Err(msg) => Err(DaemonError::Transport {
            reason: msg.clone(),
        }),
    }
}

/// Async TLS client stream adapting `tokio::net::TcpStream` + `rustls::ClientConnection` to
/// `tokio::io::{AsyncRead, AsyncWrite}` so production HTTPS shares `hyper`'s HTTP/1.1 framing,
/// wall-clock timeout, and immediate task cancellation.
struct AsyncRustlsClientStream {
    tcp: TcpStream,
    conn: rustls::ClientConnection,
    write_buf: Vec<u8>,
    write_pos: usize,
}

async fn connect_async_tls(
    addr: SocketAddr,
    host: &str,
    tls_cfg: Arc<rustls::ClientConfig>,
) -> Result<AsyncRustlsClientStream, DaemonError> {
    let mut tcp = TcpStream::connect(addr)
        .await
        .map_err(|err| DaemonError::Transport {
            reason: format!("HTTPS connect failed: {err}"),
        })?;
    let server_name =
        ServerName::try_from(host.to_string()).map_err(|_| DaemonError::InvalidMediaToolRequest {
            reason: "invalid TLS server name",
        })?;
    let mut conn = rustls::ClientConnection::new(tls_cfg, server_name).map_err(|err| {
        DaemonError::Transport {
            reason: format!("TLS client init failed: {err}"),
        }
    })?;

    let mut enc_buf = Vec::new();
    let mut read_buf = [0u8; 8192];
    while conn.is_handshaking() {
        while conn.wants_write() {
            enc_buf.clear();
            let _ = conn.write_tls(&mut enc_buf).map_err(|err| DaemonError::Transport {
                reason: format!("TLS handshake write error: {err}"),
            })?;
            if !enc_buf.is_empty() {
                tcp.write_all(&enc_buf)
                    .await
                    .map_err(|err| DaemonError::Transport {
                        reason: format!("TLS handshake TCP write failed: {err}"),
                    })?;
            }
        }
        if conn.wants_read() {
            let n = tcp
                .read(&mut read_buf)
                .await
                .map_err(|err| DaemonError::Transport {
                    reason: format!("TLS handshake TCP read failed: {err}"),
                })?;
            if n == 0 {
                return Err(DaemonError::Transport {
                    reason: "TLS handshake failed: peer closed connection unexpectedly".to_string(),
                });
            }
            let mut slice = read_buf.get(..n).unwrap_or(&[]);
            while !slice.is_empty() {
                let consumed = conn.read_tls(&mut slice).map_err(|err| DaemonError::Transport {
                    reason: format!("TLS handshake decode error: {err}"),
                })?;
                if consumed == 0 {
                    break;
                }
                let _ = conn.process_new_packets().map_err(|err| DaemonError::Transport {
                    reason: format!("TLS handshake verification failed: {err}"),
                })?;
            }
        }
    }
    while conn.wants_write() {
        enc_buf.clear();
        let _ = conn.write_tls(&mut enc_buf).map_err(|err| DaemonError::Transport {
            reason: format!("TLS post-handshake write error: {err}"),
        })?;
        if !enc_buf.is_empty() {
            tcp.write_all(&enc_buf)
                .await
                .map_err(|err| DaemonError::Transport {
                    reason: format!("TLS post-handshake TCP write failed: {err}"),
                })?;
        }
    }

    Ok(AsyncRustlsClientStream {
        tcp,
        conn,
        write_buf: Vec::new(),
        write_pos: 0,
    })
}

impl AsyncRustlsClientStream {
    fn poll_drain_tls_writes(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        loop {
            while self.write_pos < self.write_buf.len() {
                let remaining = self.write_buf.get(self.write_pos..).unwrap_or(&[]);
                match Pin::new(&mut self.tcp).poll_write(cx, remaining) {
                    Poll::Pending => return Poll::Pending,
                    Poll::Ready(Err(err)) => return Poll::Ready(Err(err)),
                    Poll::Ready(Ok(0)) => {
                        return Poll::Ready(Err(io::Error::new(
                            io::ErrorKind::WriteZero,
                            "TLS peer closed during write",
                        )));
                    }
                    Poll::Ready(Ok(n)) => {
                        self.write_pos = self.write_pos.saturating_add(n);
                    }
                }
            }
            self.write_buf.clear();
            self.write_pos = 0;
            if self.conn.wants_write() {
                self.conn.write_tls(&mut self.write_buf)?;
            } else {
                return Poll::Ready(Ok(()));
            }
        }
    }
}

impl AsyncRead for AsyncRustlsClientStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }

        let mut plain = [0u8; 8192];
        loop {
            let max_plain = buf.remaining().min(plain.len());
            let dst = plain.get_mut(..max_plain).unwrap_or(&mut []);
            match this.conn.reader().read(dst) {
                Ok(n) => {
                    if n > 0
                        && let Some(slice) = plain.get(..n)
                    {
                        buf.put_slice(slice);
                    }
                    return Poll::Ready(Ok(()));
                }
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => {}
                Err(err) => return Poll::Ready(Err(err)),
            }

            if this.write_pos < this.write_buf.len() || this.conn.wants_write() {
                match this.poll_drain_tls_writes(cx) {
                    // Fall through to `tcp.poll_read` when writes are backpressured so an early
                    // server response (e.g. 401/413) can still be read without stalling.
                    Poll::Pending => {}
                    Poll::Ready(Err(err)) => return Poll::Ready(Err(err)),
                    Poll::Ready(Ok(())) => {}
                }
            }

            let mut enc = [0u8; 8192];
            let mut enc_buf = ReadBuf::new(&mut enc);
            match Pin::new(&mut this.tcp).poll_read(cx, &mut enc_buf) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(err)) => return Poll::Ready(Err(err)),
                Poll::Ready(Ok(())) => {
                    let filled = enc_buf.filled();
                    if filled.is_empty() {
                        // TCP EOF arrived before a TLS close_notify alert. Surface UnexpectedEof
                        // so close-delimited responses cannot be silently truncated; complete
                        // Content-Length and chunked responses finish at their HTTP frame boundary.
                        return Poll::Ready(Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "TLS peer closed without close_notify",
                        )));
                    }
                    let mut slice = filled;
                    while !slice.is_empty() {
                        let consumed = this.conn.read_tls(&mut slice)?;
                        if consumed == 0 {
                            break;
                        }
                        this.conn
                            .process_new_packets()
                            .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
                    }
                }
            }
        }
    }
}

impl AsyncWrite for AsyncRustlsClientStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        match this.poll_drain_tls_writes(cx) {
            Poll::Pending => return Poll::Pending,
            Poll::Ready(Err(err)) => return Poll::Ready(Err(err)),
            Poll::Ready(Ok(())) => {}
        }

        let written = this.conn.writer().write(buf)?;
        match this.poll_drain_tls_writes(cx) {
            Poll::Ready(Err(err)) => Poll::Ready(Err(err)),
            Poll::Pending | Poll::Ready(Ok(())) => Poll::Ready(Ok(written)),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        this.conn.writer().flush()?;
        match this.poll_drain_tls_writes(cx) {
            Poll::Pending => return Poll::Pending,
            Poll::Ready(Err(err)) => return Poll::Ready(Err(err)),
            Poll::Ready(Ok(())) => {}
        }
        Pin::new(&mut this.tcp).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        this.conn.send_close_notify();
        match this.poll_drain_tls_writes(cx) {
            Poll::Pending => return Poll::Pending,
            Poll::Ready(Err(err)) => return Poll::Ready(Err(err)),
            Poll::Ready(Ok(())) => {}
        }
        Pin::new(&mut this.tcp).poll_shutdown(cx)
    }
}

fn parse_bounded_json(bytes: &[u8]) -> Result<Value, DaemonError> {
    validate_json_depth(bytes, MAX_JSON_RESPONSE_DEPTH)?;
    let text = std::str::from_utf8(bytes).map_err(|source| DaemonError::InvalidUtf8 { source })?;
    serde_json::from_str(text).map_err(|source| DaemonError::MalformedJson { source })
}

fn extract_json_value<'a>(root: &'a Value, path: &str) -> Option<&'a Value> {
    let mut current = root;
    for seg in path.split('.') {
        match current {
            Value::Object(map) => {
                current = map.get(seg)?;
            }
            Value::Array(arr) => {
                let idx = seg.parse::<usize>().ok()?;
                current = arr.get(idx)?;
            }
            _ => return None,
        }
    }
    Some(current)
}

fn extract_json_string(root: &Value, path: &str) -> Option<String> {
    match extract_json_value(root, path)? {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn extract_json_f32(root: &Value, path: &str) -> Option<f32> {
    extract_json_value(root, path)?.as_f64().map(|v| v as f32)
}

fn validate_remote_job_id(id: &str) -> Result<(), DaemonError> {
    if id.is_empty()
        || id.len() > 256
        || id.contains("..")
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "provider returned unsafe remote job_id (allowed characters: [A-Za-z0-9._-])",
        });
    }
    Ok(())
}

/// Validates and percent-encodes an optional `voice_id` before substituting `{voice_id}` into an
/// `HttpAsync` `submit.url` path segment. Rejects missing/empty values and URL structure or
/// injection characters while safely percent-encoding non-delimiter characters such as `:` or `+`.
fn validate_url_path_voice_id(raw_voice: Option<&str>) -> Result<String, DaemonError> {
    let voice = match raw_voice {
        Some(v) if !v.is_empty() => v,
        _ => {
            return Err(DaemonError::InvalidMediaToolRequest {
                reason: "HttpAsync submit.url contains {voice_id} placeholder but request.voice_id was not provided",
            });
        }
    };
    if voice == "."
        || voice.len() > zonda_proto::MAX_AUDIO_SYNTH_VOICE_ID_BYTES
        || voice.contains("..")
        || voice.contains("${")
        || voice.bytes().any(|b| {
            !b.is_ascii()
                || b.is_ascii_control()
                || b.is_ascii_whitespace()
                || matches!(b, b'/' | b'\\' | b'?' | b'#' | b'%' | b'@' | b'{' | b'}')
        })
    {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "voice_id contains characters disallowed in HttpAsync submit.url path segment",
        });
    }
    let mut encoded = String::with_capacity(voice.len());
    for b in voice.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'~' | b'-') {
            encoded.push(char::from(b));
        } else {
            let _ = std::fmt::Write::write_fmt(&mut encoded, format_args!("%{b:02X}"));
        }
    }
    Ok(encoded)
}

fn validate_no_dot_url_path_segments(url: &str) -> Result<(), DaemonError> {
    let after_scheme = url
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(url);
    if let Some((_, path_and_query)) = after_scheme.split_once('/') {
        let path_only = path_and_query
            .split(['?', '#'])
            .next()
            .unwrap_or("");
        if path_only
            .split('/')
            .any(|seg| seg == "." || seg == "..")
        {
            return Err(DaemonError::InvalidMediaToolRequest {
                reason: "expanded HttpAsync submit.url cannot contain dot path segments",
            });
        }
    }
    Ok(())
}

fn build_audio_synth_provenance_params(
    request: &AudioSynthRequest,
    source_copy_doc_path: Option<&str>,
    duration_ticks: Ticks,
    redactions: &[String],
) -> BTreeMap<String, Value> {
    let mut sanitized_params = BTreeMap::new();
    sanitized_params.insert(
        "language".to_string(),
        sanitize_json_value(&Value::String(request.language.clone()), redactions, 0),
    );
    sanitized_params.insert(
        "duration_ticks".to_string(),
        Value::Number(duration_ticks.as_i64().into()),
    );
    if let Some(voice_id) = &request.voice_id {
        sanitized_params.insert(
            "voice_id".to_string(),
            sanitize_json_value(&Value::String(voice_id.clone()), redactions, 0),
        );
    }
    if let Some(speed) = request.speed {
        sanitized_params.insert("speed".to_string(), clean_f32_json_value(speed));
    }
    if let Some(copy_doc_path) = source_copy_doc_path {
        sanitized_params.insert(
            "source_copy_doc_path".to_string(),
            sanitize_json_value(&Value::String(copy_doc_path.to_string()), redactions, 0),
        );
    }
    sanitized_params
}


fn remaining_until(deadline: Instant) -> Result<Duration, DaemonError> {
    let now = Instant::now();
    if now >= deadline {
        return Err(DaemonError::Transport {
            reason: "media job timed out".to_string(),
        });
    }
    Ok(deadline.saturating_duration_since(now))
}

fn decode_base64_bounded(input: &str, max_bytes: usize) -> Result<Vec<u8>, DaemonError> {
    let stripped = input
        .split_once(";base64,")
        .map_or(input, |(_, data)| data);
    let compact: Vec<u8> = stripped
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if compact.is_empty() || !compact.len().is_multiple_of(4) {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "invalid base64 payload in provider result",
        });
    }
    let estimated_max = (compact.len() / 4).saturating_mul(3);
    if estimated_max.saturating_sub(2) > max_bytes {
        return Err(DaemonError::PayloadTooLarge {
            actual: estimated_max,
            max: max_bytes,
        });
    }

    let mut out = Vec::with_capacity(estimated_max.min(max_bytes));
    let (quads, _) = compact.as_chunks::<4>();
    let mut chunks = quads.iter().peekable();
    while let Some(&[c0, c1, c2, c3]) = chunks.next() {
        let is_last = chunks.peek().is_none();
        let v0 = b64_val(c0)?;
        let v1 = b64_val(c1)?;
        let b0 = (v0 << 2) | (v1 >> 4);
        push_bounded(&mut out, b0, max_bytes)?;

        if c2 == b'=' {
            if !is_last || c3 != b'=' {
                return Err(DaemonError::InvalidMediaToolRequest {
                    reason: "invalid base64 padding",
                });
            }
            break;
        }
        let v2 = b64_val(c2)?;
        let b1 = (v1 << 4) | (v2 >> 2);
        push_bounded(&mut out, b1, max_bytes)?;

        if c3 == b'=' {
            if !is_last {
                return Err(DaemonError::InvalidMediaToolRequest {
                    reason: "invalid base64 padding",
                });
            }
            break;
        }
        let v3 = b64_val(c3)?;
        let b2 = (v2 << 6) | v3;
        push_bounded(&mut out, b2, max_bytes)?;
    }
    Ok(out)
}

fn b64_val(b: u8) -> Result<u8, DaemonError> {
    match b {
        b'A'..=b'Z' => Ok(b - b'A'),
        b'a'..=b'z' => Ok(b - b'a' + 26),
        b'0'..=b'9' => Ok(b - b'0' + 52),
        b'+' => Ok(62),
        b'/' => Ok(63),
        _ => Err(DaemonError::InvalidMediaToolRequest {
            reason: "invalid base64 character",
        }),
    }
}

fn push_bounded(out: &mut Vec<u8>, byte: u8, max_bytes: usize) -> Result<(), DaemonError> {
    if out.len() >= max_bytes {
        return Err(DaemonError::PayloadTooLarge {
            actual: out.len().saturating_add(1),
            max: max_bytes,
        });
    }
    out.push(byte);
    Ok(())
}


/// Allocates a validated unique temporary file path under `<canonical_project_dir>/.zonda/cache/<subdir>/`,
/// verifying that the project directory and `zonda.json` exist and are not symlinks before creating
/// any cache subdirectories.
pub(crate) fn allocate_checked_cache_temp_path(
    canonical_project_dir: &Path,
    subdir: &str,
    prefix: &str,
    ext: &str,
) -> Result<PathBuf, DaemonError> {
    let dir_meta = fs::symlink_metadata(canonical_project_dir).map_err(|source| DaemonError::Io {
        path: canonical_project_dir.to_path_buf(),
        source,
    })?;
    if dir_meta.file_type().is_symlink() {
        return Err(DaemonError::Doc(DocError::PathTraversal {
            path: canonical_project_dir.to_path_buf(),
        }));
    }
    if !dir_meta.is_dir() {
        return Err(DaemonError::Doc(DocError::NotADirectory {
            path: canonical_project_dir.to_path_buf(),
        }));
    }
    let manifest_path = canonical_project_dir.join(PROJECT_FILE_NAME);
    let manifest_meta = fs::symlink_metadata(&manifest_path).map_err(|source| DaemonError::Io {
        path: manifest_path.clone(),
        source,
    })?;
    if manifest_meta.file_type().is_symlink() {
        return Err(DaemonError::Doc(DocError::PathTraversal {
            path: manifest_path,
        }));
    }
    if !manifest_meta.is_file() {
        return Err(DaemonError::NotAFile {
            path: manifest_path,
        });
    }

    let internals = ensure_checked_subdir(canonical_project_dir, INTERNALS_DIR_NAME)?;
    let cache_dir = ensure_checked_subdir(&internals, CACHE_DIR_NAME)?;
    let target_dir = ensure_checked_subdir(&cache_dir, subdir)?;

    let safe_ext: String = ext
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(16)
        .collect();
    let safe_ext = if safe_ext.is_empty() {
        "bin".to_string()
    } else {
        safe_ext.to_ascii_lowercase()
    };

    let pid = std::process::id();
    let seq = TEMP_ARTIFACT_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut rand_bytes = [0u8; 4];
    let _ = getrandom::fill(&mut rand_bytes);
    let suffix = u32::from_le_bytes(rand_bytes);
    let path = target_dir.join(format!("{prefix}-{pid}-{seq}-{suffix:08x}.{safe_ext}"));
    validate_no_traversal(&path)?;
    Ok(path)
}

fn allocate_temp_artifact_path(
    canonical_project_dir: &Path,
    ext: &str,
) -> Result<TempArtifactGuard, DaemonError> {
    let path = allocate_checked_cache_temp_path(
        canonical_project_dir,
        MEDIA_JOBS_CACHE_DIR_NAME,
        "artifact",
        ext,
    )?;
    Ok(TempArtifactGuard { path })
}

fn verify_bounded_artifact_file(
    path: &Path,
    tool_id: &str,
    max_bytes: usize,
) -> Result<u64, DaemonError> {
    let lstat = fs::symlink_metadata(path).map_err(|source| DaemonError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if lstat.file_type().is_symlink() {
        return Err(DaemonError::Doc(DocError::PathTraversal {
            path: path.to_path_buf(),
        }));
    }
    if !lstat.is_file() {
        return Err(DaemonError::NotAFile {
            path: path.to_path_buf(),
        });
    }
    if lstat.len() > max_bytes as u64 {
        return Err(DaemonError::MediaToolOutputTooLarge {
            tool_id: tool_id.to_string(),
            max_bytes,
        });
    }
    // Verify readable bytes do not exceed max_bytes.
    let mut file = File::open(path).map_err(|source| DaemonError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let mut total = 0u64;
    let mut buf = [0u8; 8192];
    loop {
        let n = file.read(&mut buf).map_err(|source| DaemonError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > max_bytes as u64 {
            return Err(DaemonError::MediaToolOutputTooLarge {
                tool_id: tool_id.to_string(),
                max_bytes,
            });
        }
    }
    Ok(total)
}

/// Resolves an optional reference image asset ID (`reference_image_asset_id` /
/// `end_frame_asset_id`) read-only from `project.media`, ensuring the asset exists, is
/// `MediaKind::Image`, and resolves to a readable regular file on disk.
pub(crate) fn resolve_optional_reference_image(
    canonical_dir: &Path,
    project: &zonda_doc::Project,
    asset_id: Option<&str>,
    field: &'static str,
) -> Result<Option<PathBuf>, DaemonError> {
    let Some(id) = asset_id else {
        return Ok(None);
    };
    validate_identifier(id, field)?;
    let media = project.media.get(id).ok_or_else(|| {
        DaemonError::Doc(DocError::MissingReference {
            kind: "smart_media",
            id: id.to_string(),
        })
    })?;
    if media.kind != MediaKind::Image {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "video_gen reference/end frame asset must have MediaKind::Image",
        });
    }
    let resolved = resolve_smart_media_path(canonical_dir, media)?;
    if !resolved.is_file() {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "video_gen reference/end frame file is missing on disk",
        });
    }
    Ok(Some(resolved))
}

/// Validates optional `video_gen` timeline placement targets against `project` before launching
/// the background job.
pub(crate) fn validate_video_gen_placement_preflight(
    project: &zonda_doc::Project,
    deliverable_id: Option<&str>,
    track_id: Option<&str>,
) -> Result<(), DaemonError> {
    let Some(deliv_id) = deliverable_id else {
        if track_id.is_some() {
            return Err(DaemonError::InvalidMediaToolRequest {
                reason: "video_gen track_id requires deliverable_id",
            });
        }
        return Ok(());
    };
    let deliverable = project.deliverables.get(deliv_id).ok_or_else(|| {
        DaemonError::Doc(DocError::MissingReference {
            kind: "deliverable",
            id: deliv_id.to_string(),
        })
    })?;
    let composition = project
        .compositions
        .get(&deliverable.composition_id)
        .ok_or_else(|| {
            DaemonError::Doc(DocError::MissingReference {
                kind: "composition",
                id: deliverable.composition_id.clone(),
            })
        })?;
    let timeline = match &composition.body {
        CompositionKind::Timed { timeline } => timeline,
        CompositionKind::Static { .. } => {
            return Err(DaemonError::InvalidMediaToolRequest {
                reason: "video_gen timeline placement requires a timed Composition Deliverable",
            });
        }
    };
    if let Some(tid) = track_id {
        let track = timeline
            .tracks
            .iter()
            .find(|t| t.id == tid)
            .ok_or_else(|| {
                DaemonError::Doc(DocError::MissingReference {
                    kind: "track",
                    id: tid.to_string(),
                })
            })?;
        if track.kind != TrackKind::Video {
            return Err(DaemonError::InvalidMediaToolRequest {
                reason: "video_gen target track must have kind TrackKind::Video",
            });
        }
    }
    Ok(())
}

/// Resolves an optional input `media_id` from `project` into its canonical source file path
/// without mutating it.
pub(crate) fn resolve_optional_input_media(
    canonical_dir: &Path,
    project: &zonda_doc::Project,
    media_id: Option<&str>,
) -> Result<Option<PathBuf>, DaemonError> {
    let Some(mid) = media_id else {
        return Ok(None);
    };
    validate_identifier(mid, "media_id")?;
    let media = project.media.get(mid).ok_or_else(|| {
        DaemonError::Doc(DocError::MissingReference {
            kind: "smart_media",
            id: mid.to_string(),
        })
    })?;
    let resolved = resolve_smart_media_path(canonical_dir, media)?;
    Ok(Some(resolved))
}

/// Resolves the target static layer (when requested) and strictly read-only source image asset
/// for a `matte_segment` request before spawning the async job.
pub(crate) fn resolve_matte_segment_target(
    canonical_dir: &Path,
    project: &zonda_doc::Project,
    req: &zonda_proto::MatteSegmentRequest,
) -> Result<(String, PathBuf, Option<MatteLayerTarget>), DaemonError> {
    let (resolved_asset_id, layer_target) = if let Some(layer_id) = req.layer_id.as_deref() {
        let (comp_id, page_id, layer) = find_matte_layer_target(
            project,
            req.composition_id.as_deref(),
            req.page_id.as_deref(),
            layer_id,
        )?;
        let LayerKind::Image {
            media_id: layer_media_id,
        } = &layer.content
        else {
            return Err(DaemonError::InvalidMediaToolRequest {
                reason: "matte_segment target layer must be an Image Layer",
            });
        };
        if req.apply_mode == MatteApplyMode::ReplaceLayerAsset && layer.locked {
            return Err(DaemonError::Engine(EngineError::LayerLocked {
                layer_id: layer.id.clone(),
            }));
        }
        let asset_id = req
            .asset_id
            .clone()
            .unwrap_or_else(|| layer_media_id.clone());
        (
            asset_id,
            Some(MatteLayerTarget {
                composition_id: comp_id,
                page_id,
                layer_id: layer.id.clone(),
            }),
        )
    } else {
        let asset_id = req.asset_id.clone().ok_or(DaemonError::InvalidMediaToolRequest {
            reason: "matte_segment requires asset_id or layer_id",
        })?;
        (asset_id, None)
    };

    let source_media = project.media.get(&resolved_asset_id).ok_or_else(|| {
        DaemonError::Doc(DocError::MissingReference {
            kind: "smart_media",
            id: resolved_asset_id.clone(),
        })
    })?;
    if source_media.kind != MediaKind::Image {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "matte_segment source Smart Media asset must be an image",
        });
    }
    // Validate resolved IDs upfront against MatteSegmentResult's strict `..`-free contract so an
    // incompatible existing document identifier fails cleanly before running the tool or committing.
    if resolved_asset_id.contains("..") {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "matte_segment source asset_id cannot contain parent-directory segments",
        });
    }
    if let Some(target) = &layer_target
        && (target.composition_id.contains("..")
            || target.page_id.contains("..")
            || target.layer_id.contains(".."))
    {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "matte_segment target layer coordinates cannot contain parent-directory segments",
        });
    }
    let source_path = resolve_smart_media_path(canonical_dir, source_media)?;
    Ok((resolved_asset_id, source_path, layer_target))
}

fn find_matte_layer_target<'a>(
    project: &'a zonda_doc::Project,
    composition_id: Option<&str>,
    page_id: Option<&str>,
    layer_id: &str,
) -> Result<(String, String, &'a Layer), DaemonError> {
    if let (Some(cid), Some(pid)) = (composition_id, page_id) {
        let (_, _, layer) = find_static_layer_with_index(project, cid, pid, layer_id)?;
        return Ok((cid.to_string(), pid.to_string(), layer));
    }

    let mut found: Vec<(String, String, &'a Layer)> = Vec::new();
    for (cid, comp) in &project.compositions {
        if let Some(filter_cid) = composition_id
            && cid != filter_cid
        {
            continue;
        }
        let CompositionKind::Static { pages } = &comp.body else {
            continue;
        };
        for page in pages {
            if let Some(filter_pid) = page_id
                && page.id != filter_pid
            {
                continue;
            }
            if let Some(layer) = page.layers.iter().find(|l| l.id == layer_id) {
                found.push((cid.clone(), page.id.clone(), layer));
            }
        }
    }

    match found.len() {
        0 => Err(DaemonError::Engine(EngineError::NotFound {
            kind: "layer",
            id: layer_id.to_string(),
        })),
        1 => found
            .into_iter()
            .next()
            .ok_or_else(|| {
                DaemonError::Engine(EngineError::NotFound {
                    kind: "layer",
                    id: layer_id.to_string(),
                })
            }),
        _ => Err(DaemonError::InvalidMediaToolRequest {
            reason: "matte_segment layer_id matched multiple pages; specify composition_id and page_id",
        }),
    }
}

fn find_static_layer_with_index<'a>(
    project: &'a zonda_doc::Project,
    composition_id: &str,
    page_id: &str,
    layer_id: &str,
) -> Result<(usize, &'a Page, &'a Layer), DaemonError> {
    let comp = project.compositions.get(composition_id).ok_or_else(|| {
        DaemonError::Engine(EngineError::NotFound {
            kind: "composition",
            id: composition_id.to_string(),
        })
    })?;
    let CompositionKind::Static { pages } = &comp.body else {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "matte_segment layer target must live in a static composition",
        });
    };
    let page = pages.iter().find(|p| p.id == page_id).ok_or_else(|| {
        DaemonError::Engine(EngineError::NotFound {
            kind: "page",
            id: page_id.to_string(),
        })
    })?;
    let (idx, layer) = page
        .layers
        .iter()
        .enumerate()
        .find(|(_, l)| l.id == layer_id)
        .ok_or_else(|| {
            DaemonError::Engine(EngineError::NotFound {
                kind: "layer",
                id: layer_id.to_string(),
            })
        })?;
    Ok((idx, page, layer))
}

fn allocate_unique_cutout_layer_id(base_layer_id: &str, existing_layers: &[Layer]) -> String {
    let candidate = format!("{base_layer_id}-cutout");
    if !existing_layers.iter().any(|l| l.id == candidate) {
        return candidate;
    }
    for idx in 2u32..=10_000 {
        let next = format!("{base_layer_id}-cutout-{idx}");
        if !existing_layers.iter().any(|l| l.id == next) {
            return next;
        }
    }
    format!(
        "{base_layer_id}-cutout-{}",
        TEMP_ARTIFACT_COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

fn open_regular_file_readonly(path: &Path) -> Result<(File, fs::Metadata), DaemonError> {
    #[cfg(unix)]
    let file = {
        use std::os::unix::fs::OpenOptionsExt;

        fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
            .map_err(|source| {
                if source.raw_os_error() == Some(libc::ELOOP) {
                    DaemonError::NotAFile {
                        path: path.to_path_buf(),
                    }
                } else {
                    DaemonError::Io {
                        path: path.to_path_buf(),
                        source,
                    }
                }
            })?
    };

    #[cfg(not(unix))]
    let file = {
        let lstat = fs::symlink_metadata(path).map_err(|source| DaemonError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        if lstat.file_type().is_symlink() || !lstat.file_type().is_file() {
            return Err(DaemonError::NotAFile {
                path: path.to_path_buf(),
            });
        }
        File::open(path).map_err(|source| DaemonError::Io {
            path: path.to_path_buf(),
            source,
        })?
    };

    let meta = file.metadata().map_err(|source| DaemonError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if !meta.file_type().is_file() {
        return Err(DaemonError::NotAFile {
            path: path.to_path_buf(),
        });
    }
    Ok((file, meta))
}

fn stage_readonly_input_copy(src: &Path, dst: &Path) -> Result<(), DaemonError> {
    let (file, meta) = open_regular_file_readonly(src)?;
    if meta.len() == 0 || meta.len() > MAX_COPY_IMPORT_BYTES {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "source image is empty or exceeds maximum supported byte size",
        });
    }
    let mut reader = file.take(MAX_COPY_IMPORT_BYTES.saturating_add(1));
    let mut writer = File::create(dst).map_err(|source| DaemonError::Io {
        path: dst.to_path_buf(),
        source,
    })?;
    let copied = io::copy(&mut reader, &mut writer).map_err(|source| DaemonError::Io {
        path: dst.to_path_buf(),
        source,
    })?;
    if copied == 0 || copied > MAX_COPY_IMPORT_BYTES {
        let _ = fs::remove_file(dst);
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "source image is empty or exceeds maximum supported byte size",
        });
    }
    writer.flush().map_err(|source| DaemonError::Io {
        path: dst.to_path_buf(),
        source,
    })?;
    drop(writer);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(dst, fs::Permissions::from_mode(0o444));
    }
    Ok(())
}

fn str_contains_param_placeholder(s: &str, param_name: &str) -> bool {
    if !s.starts_with("${")
        && let Some(key) = s.strip_prefix('{').and_then(|r| r.strip_suffix('}'))
        && !key.contains('{')
        && !key.contains('}')
    {
        return key == param_name;
    }

    let mut rest = s;
    while let Some(open) = rest.find('{') {
        let is_dollar_ref = open > 0 && rest.as_bytes().get(open - 1) == Some(&b'$');
        let after = rest.get(open + 1..).unwrap_or("");
        let Some(close) = after.find('}') else {
            return false;
        };
        let key = after.get(..close).unwrap_or("");
        if !is_dollar_ref && key == param_name {
            return true;
        }
        rest = after.get(close + 1..).unwrap_or("");
    }
    false
}

fn http_submit_requires_inline_image(method: HttpMethod, body_template: &Value) -> bool {
    !matches!(method, HttpMethod::Get)
        && json_contains_param_placeholder(body_template, "input_image_base64")
}

fn json_contains_param_placeholder(val: &Value, param_name: &str) -> bool {
    match val {
        Value::String(s) => str_contains_param_placeholder(s, param_name),
        Value::Array(items) => items
            .iter()
            .any(|item| json_contains_param_placeholder(item, param_name)),
        Value::Object(map) => map
            .values()
            .any(|v| json_contains_param_placeholder(v, param_name)),
        Value::Null | Value::Bool(_) | Value::Number(_) => false,
    }
}

fn read_and_encode_base64_readonly(path: &Path, max_raw_bytes: usize) -> Result<String, DaemonError> {
    let (file, meta) = open_regular_file_readonly(path)?;
    if meta.len() > max_raw_bytes as u64 {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "source image exceeds maximum size for inline base64 HTTP submit body",
        });
    }
    let mut raw = Vec::with_capacity(usize::try_from(meta.len()).unwrap_or(0));
    file.take((max_raw_bytes as u64).saturating_add(1))
        .read_to_end(&mut raw)
        .map_err(|source| DaemonError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    if raw.is_empty() || raw.len() > max_raw_bytes {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "source image is empty or exceeds base64 HTTP submit byte limit",
        });
    }
    Ok(crate::mcp::encode_base64_standard(&raw))
}

fn lock_store(store: &StdMutex<MediaJobStore>) -> std::sync::MutexGuard<'_, MediaJobStore> {
    match store.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn emit_media_job_ws(
    ws_tx: &broadcast::Sender<WsServerMessage>,
    ws_sequence: &AtomicU64,
    record: &MediaJobRecord,
) {
    let sequence = ws_sequence.fetch_add(1, Ordering::Relaxed);
    let _ = ws_tx.send(WsServerMessage::MediaJobEvent {
        project_dir: record.project_dir.clone(),
        sequence,
        job: record.clone(),
    });
}

fn validate_media_job_id(job_id: &str) -> Result<(), DaemonError> {
    let trimmed = job_id.trim();
    if trimmed.is_empty()
        || trimmed.len() > 128
        || trimmed.contains('\0')
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
    {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "invalid media job_id",
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
    use serde_json::json;
    use tokio::net::TcpListener;

    fn render_body_template(
        template: &Value,
        params: &BTreeMap<String, Value>,
        secret_store: &UserSecretStore,
        redactions: &mut Vec<String>,
    ) -> Result<Value, DaemonError> {
        render_body_template_with_budget(
            template,
            params,
            secret_store,
            redactions,
            MAX_HTTP_BODY_BYTES,
        )
    }

    // Test-only ECDSA P-256 CA + end-entity loopback certificate chain (IP:127.0.0.1, DNS:localhost),
    // valid 2020-01-01..2099-01-01, used solely for hermetic in-process TLS tests.
    const TEST_CA_CERT_DER: &[u8] = &[
        0x30, 0x82, 0x01, 0x40, 0x30, 0x81, 0xe6, 0xa0, 0x03, 0x02, 0x01, 0x02, 0x02, 0x01, 0x01, 0x30,
        0x0a, 0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02, 0x30, 0x16, 0x31, 0x14, 0x30,
        0x12, 0x06, 0x03, 0x55, 0x04, 0x03, 0x0c, 0x0b, 0x5a, 0x6f, 0x6e, 0x64, 0x61, 0x54, 0x65, 0x73,
        0x74, 0x43, 0x41, 0x30, 0x20, 0x17, 0x0d, 0x32, 0x30, 0x30, 0x31, 0x30, 0x31, 0x30, 0x30, 0x30,
        0x30, 0x30, 0x30, 0x5a, 0x18, 0x0f, 0x32, 0x30, 0x39, 0x39, 0x30, 0x31, 0x30, 0x31, 0x30, 0x30,
        0x30, 0x30, 0x30, 0x30, 0x5a, 0x30, 0x16, 0x31, 0x14, 0x30, 0x12, 0x06, 0x03, 0x55, 0x04, 0x03,
        0x0c, 0x0b, 0x5a, 0x6f, 0x6e, 0x64, 0x61, 0x54, 0x65, 0x73, 0x74, 0x43, 0x41, 0x30, 0x59, 0x30,
        0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08, 0x2a, 0x86, 0x48, 0xce,
        0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00, 0x04, 0x7e, 0x41, 0xc3, 0x99, 0x05, 0x46, 0x7f, 0x06,
        0xf2, 0x94, 0x7f, 0x5a, 0x89, 0x54, 0x2f, 0x95, 0xd2, 0xa2, 0x33, 0xe3, 0x5a, 0x9a, 0x36, 0x4d,
        0xe4, 0xa6, 0xb8, 0xe9, 0xd5, 0x84, 0x85, 0x59, 0x28, 0x84, 0x19, 0x22, 0x3c, 0x09, 0xd2, 0xf2,
        0xd8, 0x31, 0x8d, 0x39, 0xfd, 0xda, 0xa2, 0xc7, 0x1a, 0xd3, 0x46, 0xfd, 0x75, 0x5b, 0x33, 0x17,
        0x72, 0x6c, 0xae, 0x55, 0x4f, 0xcc, 0xd5, 0xe6, 0xa3, 0x23, 0x30, 0x21, 0x30, 0x0f, 0x06, 0x03,
        0x55, 0x1d, 0x13, 0x01, 0x01, 0xff, 0x04, 0x05, 0x30, 0x03, 0x01, 0x01, 0xff, 0x30, 0x0e, 0x06,
        0x03, 0x55, 0x1d, 0x0f, 0x01, 0x01, 0xff, 0x04, 0x04, 0x03, 0x02, 0x01, 0x06, 0x30, 0x0a, 0x06,
        0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02, 0x03, 0x49, 0x00, 0x30, 0x46, 0x02, 0x21,
        0x00, 0xb4, 0x21, 0x5a, 0xd0, 0x23, 0xeb, 0xc8, 0xd6, 0x4a, 0x09, 0x52, 0x2b, 0xf2, 0x50, 0x22,
        0x44, 0x1b, 0xe9, 0x79, 0x0f, 0xfa, 0x43, 0xe6, 0x98, 0xcc, 0x03, 0x64, 0xb0, 0x22, 0x48, 0xa1,
        0xe8, 0x02, 0x21, 0x00, 0xe0, 0x3d, 0xab, 0xd8, 0xe4, 0x28, 0x11, 0x38, 0x07, 0x80, 0x95, 0x08,
        0x66, 0x2f, 0xf9, 0xa3, 0xc1, 0x60, 0x7f, 0xc3, 0x12, 0xd9, 0x0a, 0xfb, 0xb6, 0x48, 0x90, 0x52,
        0x1a, 0x47, 0xce, 0x80,
    ];
    const TEST_LOOPBACK_CERT_DER: &[u8] = &[
        0x30, 0x82, 0x01, 0x6c, 0x30, 0x82, 0x01, 0x12, 0xa0, 0x03, 0x02, 0x01, 0x02, 0x02, 0x01, 0x02,
        0x30, 0x0a, 0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02, 0x30, 0x16, 0x31, 0x14,
        0x30, 0x12, 0x06, 0x03, 0x55, 0x04, 0x03, 0x0c, 0x0b, 0x5a, 0x6f, 0x6e, 0x64, 0x61, 0x54, 0x65,
        0x73, 0x74, 0x43, 0x41, 0x30, 0x20, 0x17, 0x0d, 0x32, 0x30, 0x30, 0x31, 0x30, 0x31, 0x30, 0x30,
        0x30, 0x30, 0x30, 0x30, 0x5a, 0x18, 0x0f, 0x32, 0x30, 0x39, 0x39, 0x30, 0x31, 0x30, 0x31, 0x30,
        0x30, 0x30, 0x30, 0x30, 0x30, 0x5a, 0x30, 0x14, 0x31, 0x12, 0x30, 0x10, 0x06, 0x03, 0x55, 0x04,
        0x03, 0x0c, 0x09, 0x31, 0x32, 0x37, 0x2e, 0x30, 0x2e, 0x30, 0x2e, 0x31, 0x30, 0x59, 0x30, 0x13,
        0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d,
        0x03, 0x01, 0x07, 0x03, 0x42, 0x00, 0x04, 0xe5, 0xb7, 0x57, 0x79, 0xd9, 0xf5, 0x1f, 0x82, 0xc5,
        0x39, 0x7d, 0x29, 0xf3, 0x94, 0x36, 0x01, 0xc7, 0x0d, 0xd6, 0xb6, 0xb5, 0x16, 0x0f, 0xff, 0x50,
        0x09, 0xa1, 0xc4, 0xb5, 0x25, 0xff, 0xdc, 0x6b, 0x78, 0xe1, 0x18, 0x8d, 0xd5, 0x7c, 0x83, 0x0d,
        0xff, 0x97, 0xeb, 0x7f, 0x84, 0x87, 0xf5, 0xf1, 0xf3, 0x32, 0x6e, 0xcf, 0x0d, 0x7d, 0x14, 0x43,
        0xd3, 0x96, 0x53, 0xfb, 0xa7, 0xf6, 0x11, 0xa3, 0x51, 0x30, 0x4f, 0x30, 0x0c, 0x06, 0x03, 0x55,
        0x1d, 0x13, 0x01, 0x01, 0xff, 0x04, 0x02, 0x30, 0x00, 0x30, 0x0e, 0x06, 0x03, 0x55, 0x1d, 0x0f,
        0x01, 0x01, 0xff, 0x04, 0x04, 0x03, 0x02, 0x07, 0x80, 0x30, 0x13, 0x06, 0x03, 0x55, 0x1d, 0x25,
        0x04, 0x0c, 0x30, 0x0a, 0x06, 0x08, 0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01, 0x30, 0x1a,
        0x06, 0x03, 0x55, 0x1d, 0x11, 0x04, 0x13, 0x30, 0x11, 0x87, 0x04, 0x7f, 0x00, 0x00, 0x01, 0x82,
        0x09, 0x6c, 0x6f, 0x63, 0x61, 0x6c, 0x68, 0x6f, 0x73, 0x74, 0x30, 0x0a, 0x06, 0x08, 0x2a, 0x86,
        0x48, 0xce, 0x3d, 0x04, 0x03, 0x02, 0x03, 0x48, 0x00, 0x30, 0x45, 0x02, 0x20, 0x2d, 0x4d, 0xd0,
        0xae, 0x84, 0x6e, 0xe4, 0x53, 0xcf, 0x4f, 0xb0, 0x44, 0x01, 0xf1, 0x42, 0x97, 0x58, 0xdb, 0x7a,
        0x12, 0x3f, 0xe5, 0x17, 0x8f, 0x07, 0x91, 0x8d, 0x37, 0x6c, 0x3a, 0xb5, 0xda, 0x02, 0x21, 0x00,
        0xbc, 0xc1, 0x40, 0x4c, 0xf9, 0xbf, 0x48, 0x74, 0xec, 0xac, 0x73, 0x44, 0xf5, 0xc7, 0xb1, 0x1a,
        0x04, 0xff, 0x51, 0x6c, 0x85, 0x8a, 0x78, 0x3b, 0xe7, 0x6c, 0x18, 0x9c, 0xba, 0xfe, 0x39, 0xbb,
    ];
    const TEST_LOOPBACK_KEY_DER: &[u8] = &[
        0x30, 0x81, 0x87, 0x02, 0x01, 0x00, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02,
        0x01, 0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x04, 0x6d, 0x30, 0x6b, 0x02,
        0x01, 0x01, 0x04, 0x20, 0xe0, 0x15, 0x4c, 0x34, 0xd3, 0xa8, 0xf7, 0xbc, 0xd7, 0xdf, 0x07, 0x14,
        0x5b, 0x5c, 0xc6, 0x77, 0x42, 0xbb, 0x0f, 0x0c, 0xcf, 0x18, 0x4d, 0x17, 0x3c, 0x7a, 0x96, 0xee,
        0x14, 0xd1, 0x87, 0xf3, 0xa1, 0x44, 0x03, 0x42, 0x00, 0x04, 0xe5, 0xb7, 0x57, 0x79, 0xd9, 0xf5,
        0x1f, 0x82, 0xc5, 0x39, 0x7d, 0x29, 0xf3, 0x94, 0x36, 0x01, 0xc7, 0x0d, 0xd6, 0xb6, 0xb5, 0x16,
        0x0f, 0xff, 0x50, 0x09, 0xa1, 0xc4, 0xb5, 0x25, 0xff, 0xdc, 0x6b, 0x78, 0xe1, 0x18, 0x8d, 0xd5,
        0x7c, 0x83, 0x0d, 0xff, 0x97, 0xeb, 0x7f, 0x84, 0x87, 0xf5, 0xf1, 0xf3, 0x32, 0x6e, 0xcf, 0x0d,
        0x7d, 0x14, 0x43, 0xd3, 0x96, 0x53, 0xfb, 0xa7, 0xf6, 0x11,
    ];

    fn test_tls_configs() -> (Arc<rustls::ServerConfig>, Arc<rustls::ClientConfig>) {
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let ca_cert = CertificateDer::from(TEST_CA_CERT_DER.to_vec());
        let leaf_cert = CertificateDer::from(TEST_LOOPBACK_CERT_DER.to_vec());
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(TEST_LOOPBACK_KEY_DER.to_vec()));
        let server_cfg = rustls::ServerConfig::builder_with_provider(Arc::clone(&provider))
            .with_safe_default_protocol_versions()
            .expect("server protocol versions")
            .with_no_client_auth()
            .with_single_cert(vec![leaf_cert], key)
            .expect("server cert");

        let mut roots = rustls::RootCertStore::empty();
        roots.add(ca_cert).expect("add test CA root cert");
        let client_cfg = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("client protocol versions")
            .with_root_certificates(roots)
            .with_no_client_auth();
        (Arc::new(server_cfg), Arc::new(client_cfg))
    }

    async fn spawn_raw_tls_server(
        server_cfg: Arc<rustls::ServerConfig>,
        raw_response: Vec<u8>,
        send_close_notify: bool,
        drip_delay: Option<Duration>,
    ) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind tls");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            let Ok((mut tcp, _)) = listener.accept().await else {
                return;
            };
            let mut conn = rustls::ServerConnection::new(server_cfg).expect("server conn");
            let mut enc = Vec::new();
            let mut buf = [0u8; 4096];
            while conn.is_handshaking() {
                if conn.wants_read() {
                    let Ok(n) = tcp.read(&mut buf).await else { return };
                    if n == 0 {
                        return;
                    }
                    let mut slice = &buf[..n];
                    while !slice.is_empty() {
                        if conn.read_tls(&mut slice).is_err() || conn.process_new_packets().is_err()
                        {
                            return;
                        }
                    }
                }
                while conn.wants_write() {
                    enc.clear();
                    if conn.write_tls(&mut enc).is_err() || tcp.write_all(&enc).await.is_err() {
                        return;
                    }
                }
            }
            // Read request headers until \r\n\r\n.
            let mut req_buf = Vec::new();
            while !req_buf.windows(4).any(|w| w == b"\r\n\r\n") {
                let mut plain = [0u8; 1024];
                match conn.reader().read(&mut plain) {
                    Ok(n) if n > 0 => req_buf.extend_from_slice(&plain[..n]),
                    _ => {
                        let Ok(n) = tcp.read(&mut buf).await else { return };
                        if n == 0 {
                            return;
                        }
                        let mut slice = &buf[..n];
                        while !slice.is_empty() {
                            if conn.read_tls(&mut slice).is_err()
                                || conn.process_new_packets().is_err()
                            {
                                return;
                            }
                        }
                    }
                }
            }

            if let Some(delay) = drip_delay {
                for b in raw_response {
                    if conn.writer().write_all(&[b]).is_err() {
                        return;
                    }
                    while conn.wants_write() {
                        enc.clear();
                        if conn.write_tls(&mut enc).is_err() || tcp.write_all(&enc).await.is_err() {
                            return;
                        }
                    }
                    tokio::time::sleep(delay).await;
                }
            } else {
                let _ = conn.writer().write_all(&raw_response);
                if send_close_notify {
                    conn.send_close_notify();
                }
                while conn.wants_write() {
                    enc.clear();
                    if conn.write_tls(&mut enc).is_err() || tcp.write_all(&enc).await.is_err() {
                        return;
                    }
                }
            }
        });
        addr
    }

    #[tokio::test]
    async fn https_async_tls_handles_no_close_notify_chunked_truncation_slowloris_and_cancel() {
        let (server_cfg, client_cfg) = test_tls_configs();
        let policy = HttpEndpointPolicy::allow_loopback_for_tests();

        // 1. Content-Length response where server drops TCP without TLS close_notify.
        let body = br#"{"ok":true,"source":"tls-no-close-notify"}"#;
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
            body.len(),
            String::from_utf8_lossy(body)
        )
        .into_bytes();
        let addr = spawn_raw_tls_server(Arc::clone(&server_cfg), resp, false, None).await;
        let (_tx, rx) = watch::channel(false);
        let outcome = send_bounded_http_request_with_tls(
            &format!("https://127.0.0.1:{}/v1/submit", addr.port()),
            HttpUrlMode::ManifestEndpoint,
            HttpMethod::Post,
            &[],
            Some(br#"{"prompt":"hi"}"#.to_vec()),
            Duration::from_secs(5),
            4096,
            policy,
            rx,
            Some(Arc::clone(&client_cfg)),
        )
        .await
        .expect("HTTPS Content-Length response without close_notify must succeed");
        match outcome {
            HttpTransferOutcome::Body(bytes) => assert_eq!(bytes, body),
            HttpTransferOutcome::Cancelled => panic!("unexpected cancel"),
        }

        // 1b. Close-delimited HTTPS response WITHOUT close_notify MUST fail (prevents silent TLS truncation).
        let close_delimited_trunc =
            b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\n\r\npartial-no-close-notify".to_vec();
        let addr1b = spawn_raw_tls_server(
            Arc::clone(&server_cfg),
            close_delimited_trunc,
            false,
            None,
        )
        .await;
        let (_tx1b, rx1b) = watch::channel(false);
        let err1b = send_bounded_http_request_with_tls(
            &format!("https://127.0.0.1:{}/v1/close-delimited", addr1b.port()),
            HttpUrlMode::PresignedDownload,
            HttpMethod::Get,
            &[],
            None,
            Duration::from_secs(5),
            4096,
            policy,
            rx1b,
            Some(Arc::clone(&client_cfg)),
        )
        .await;
        assert!(
            err1b.is_err(),
            "close-delimited HTTPS response without TLS close_notify must fail"
        );

        // 1c. Close-delimited HTTPS response WITH TLS close_notify succeeds cleanly (and presigned query passes download mode).
        let close_delimited_ok =
            b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\n\r\ncomplete-artifact".to_vec();
        let addr1c =
            spawn_raw_tls_server(Arc::clone(&server_cfg), close_delimited_ok, true, None).await;
        let (_tx1c, rx1c) = watch::channel(false);
        let outcome1c = send_bounded_http_request_with_tls(
            &format!(
                "https://127.0.0.1:{}/out.png?X-Amz-Credential=AKIAIOSFODNN7EXAMPLE&X-Amz-Security-Token=tok123",
                addr1c.port()
            ),
            HttpUrlMode::PresignedDownload,
            HttpMethod::Get,
            &[],
            None,
            Duration::from_secs(5),
            4096,
            policy,
            rx1c,
            Some(Arc::clone(&client_cfg)),
        )
        .await
        .expect("close-delimited HTTPS response with close_notify and presigned query must succeed");
        match outcome1c {
            HttpTransferOutcome::Body(bytes) => assert_eq!(bytes, b"complete-artifact"),
            HttpTransferOutcome::Cancelled => panic!("unexpected cancel"),
        }

        // 2. Chunked Transfer-Encoding response over HTTPS.
        let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n".to_vec();
        let addr2 = spawn_raw_tls_server(Arc::clone(&server_cfg), chunked, true, None).await;
        let (_tx2, rx2) = watch::channel(false);
        let outcome2 = send_bounded_http_request_with_tls(
            &format!("https://127.0.0.1:{}/v1/chunked", addr2.port()),
            HttpUrlMode::ManifestEndpoint,
            HttpMethod::Get,
            &[],
            None,
            Duration::from_secs(5),
            4096,
            policy,
            rx2,
            Some(Arc::clone(&client_cfg)),
        )
        .await
        .expect("chunked HTTPS response must succeed");
        match outcome2 {
            HttpTransferOutcome::Body(bytes) => assert_eq!(bytes, b"hello world"),
            HttpTransferOutcome::Cancelled => panic!("unexpected cancel"),
        }

        // 3. Truncated Content-Length body must fail instead of returning partial bytes.
        let truncated =
            b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nshort".to_vec();
        let addr3 = spawn_raw_tls_server(Arc::clone(&server_cfg), truncated, false, None).await;
        let (_tx3, rx3) = watch::channel(false);
        let err3 = send_bounded_http_request_with_tls(
            &format!("https://127.0.0.1:{}/v1/trunc", addr3.port()),
            HttpUrlMode::ManifestEndpoint,
            HttpMethod::Get,
            &[],
            None,
            Duration::from_secs(5),
            4096,
            policy,
            rx3,
            Some(Arc::clone(&client_cfg)),
        )
        .await;
        assert!(err3.is_err(), "truncated HTTPS response must fail");

        // 4. Slowloris server dripping 1 byte every 30ms is bounded by wall-clock timeout.
        let slow = b"HTTP/1.1 200 OK\r\nContent-Length: 50\r\n\r\n01234567890123456789012345678901234567890123456789".to_vec();
        let addr4 = spawn_raw_tls_server(
            Arc::clone(&server_cfg),
            slow,
            true,
            Some(Duration::from_millis(30)),
        )
        .await;
        let (_tx4, rx4) = watch::channel(false);
        let start = Instant::now();
        let err4 = send_bounded_http_request_with_tls(
            &format!("https://127.0.0.1:{}/v1/slow", addr4.port()),
            HttpUrlMode::ManifestEndpoint,
            HttpMethod::Get,
            &[],
            None,
            Duration::from_millis(120),
            4096,
            policy,
            rx4,
            Some(Arc::clone(&client_cfg)),
        )
        .await;
        assert!(err4.is_err(), "slowloris HTTPS server must time out");
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "wall-clock timeout must abort promptly"
        );

        // 5. Watch-channel cancellation fired mid-flight aborts HTTPS request immediately.
        let slow2 = b"HTTP/1.1 200 OK\r\nContent-Length: 50\r\n\r\n01234567890123456789012345678901234567890123456789".to_vec();
        let addr5 = spawn_raw_tls_server(
            Arc::clone(&server_cfg),
            slow2,
            true,
            Some(Duration::from_millis(40)),
        )
        .await;
        let (tx5, rx5) = watch::channel(false);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(60)).await;
            let _ = tx5.send(true);
        });
        let outcome5 = send_bounded_http_request_with_tls(
            &format!("https://127.0.0.1:{}/v1/cancel", addr5.port()),
            HttpUrlMode::ManifestEndpoint,
            HttpMethod::Get,
            &[],
            None,
            Duration::from_secs(10),
            4096,
            policy,
            rx5,
            Some(Arc::clone(&client_cfg)),
        )
        .await
        .expect("cancelled HTTPS request returns Cancelled");
        assert!(matches!(outcome5, HttpTransferOutcome::Cancelled));
    }

    #[test]
    fn render_body_template_rejects_oversized_amplification() {
        let store = UserSecretStore::new();
        let mut params = BTreeMap::new();
        params.insert("p".to_string(), json!("A".repeat(4096)));
        let amplified_template = json!({
            "payload": "{p}".repeat(500)
        });
        let mut redactions = Vec::new();
        let err = render_body_template(&amplified_template, &params, &store, &mut redactions);
        assert!(
            matches!(err, Err(DaemonError::InvalidMediaToolRequest { .. })),
            "amplified HTTP body template must fail cleanly, got {err:?}"
        );

        // Standalone huge array/object parameter is also bounded before cloning.
        let mut big_params = BTreeMap::new();
        big_params.insert("big".to_string(), json!("B".repeat(MAX_HTTP_BODY_BYTES + 16)));
        let standalone_template = json!({ "data": "{big}" });
        let err2 = render_body_template(&standalone_template, &big_params, &store, &mut redactions);
        assert!(matches!(
            err2,
            Err(DaemonError::InvalidMediaToolRequest { .. })
        ));

        // Control characters like `\x01` escape to 6 bytes (`\u0001`) in JSON and must be counted
        // by escaped length against `MAX_HTTP_BODY_BYTES` before `serde_json::to_vec`.
        let ctrl_count = (MAX_HTTP_BODY_BYTES / 6) + 128; // ~175 KiB raw, > 1 MiB JSON-escaped
        let ctrl_str = "\x01".repeat(ctrl_count);
        assert!(ctrl_str.len() < MAX_HTTP_BODY_BYTES);
        let mut ctrl_params = BTreeMap::new();
        ctrl_params.insert("ctrl".to_string(), json!(ctrl_str));

        let err_ctrl_standalone = render_body_template(
            &json!({ "data": "{ctrl}" }),
            &ctrl_params,
            &store,
            &mut redactions,
        );
        assert!(
            matches!(
                err_ctrl_standalone,
                Err(DaemonError::InvalidMediaToolRequest { .. })
            ),
            "standalone control-char param exceeding JSON-escaped cap must fail, got {err_ctrl_standalone:?}"
        );

        let err_ctrl_interp = render_body_template(
            &json!({ "data": "prefix-{ctrl}" }),
            &ctrl_params,
            &store,
            &mut redactions,
        );
        assert!(
            matches!(
                err_ctrl_interp,
                Err(DaemonError::InvalidMediaToolRequest { .. })
            ),
            "interpolated control-char param exceeding JSON-escaped cap must fail, got {err_ctrl_interp:?}"
        );

        // Verify `json_escaped_str_len` matches `serde_json` escaping exactly.
        let sample = "a\"b\\c\n\r\t\x08\x0c\x01\x1f\u{00e9}";
        let serialized = serde_json::to_string(sample).expect("serialize sample");
        assert_eq!(json_escaped_str_len(sample) + 2, serialized.len());
    }

    #[test]
    fn render_general_subprocess_argv_rejects_amplification_and_env_refs() {
        let out_path = Path::new("/tmp/zonda-out.png");

        // 1. Rejects `${env:...}` and `${secret:...}` defensively at render time.
        let empty_params = BTreeMap::new();
        for forbidden in ["${env:SECRET_TOKEN}", "--token=${env:API_KEY}", "${secret:K}"] {
            let tpl = vec![forbidden.to_string()];
            let err =
                render_general_subprocess_argv(&tpl, &empty_params, None, None, &[], out_path);
            assert!(
                matches!(err, Err(DaemonError::InvalidMediaToolRequest { .. })),
                "subprocess argv render must reject `{forbidden}`, got {err:?}"
            );
        }

        // 2. Single argument amplification exceeds per-arg cap cleanly.
        let mut params = BTreeMap::new();
        params.insert("p".to_string(), json!("X".repeat(2048)));
        let single_arg_amp = vec!["{p}".repeat(40)];
        let err_arg =
            render_general_subprocess_argv(&single_arg_amp, &params, None, None, &[], out_path);
        assert!(matches!(
            err_arg,
            Err(DaemonError::InvalidMediaToolRequest { .. })
        ));

        // 3. Total argv amplification across multiple valid-sized args exceeds 256 KiB cap cleanly.
        let mut params_total = BTreeMap::new();
        params_total.insert("chunk".to_string(), json!("Y".repeat(32 * 1024)));
        let multi_arg_amp = vec!["{chunk}".to_string(); 10];
        let err_total = render_general_subprocess_argv(
            &multi_arg_amp,
            &params_total,
            None,
            None,
            &[],
            out_path,
        );
        assert!(matches!(
            err_total,
            Err(DaemonError::InvalidMediaToolRequest { .. })
        ));
    }

    #[test]
    fn render_body_template_single_pass_preserves_braces_in_secrets_and_params() {
        let mut store = UserSecretStore::new();
        store
            .set_secret("BRACE_SECRET", "tok-{prompt}-end")
            .expect("set brace secret");
        let mut params = BTreeMap::new();
        params.insert("prompt".to_string(), json!("hello ${secret:BRACE_SECRET}"));
        let template = json!({
            "auth": "${secret:BRACE_SECRET}",
            "combined": "p={prompt} s=${secret:BRACE_SECRET}"
        });
        let mut redactions = Vec::new();
        let rendered =
            render_body_template(&template, &params, &store, &mut redactions).expect("render");
        assert_eq!(rendered["auth"], json!("tok-{prompt}-end"));
        assert_eq!(
            rendered["combined"],
            json!("p=hello ${secret:BRACE_SECRET} s=tok-{prompt}-end")
        );
    }

    #[test]
    fn validate_remote_job_id_rejects_url_injection_characters() {
        for bad in [
            "",
            "..",
            "a..b",
            "id?foo=bar",
            "id#frag",
            "evil@host",
            "id%2fescape",
            "id:8080",
            "a/b",
            "a\\b",
            "has space",
        ] {
            assert!(
                validate_remote_job_id(bad).is_err(),
                "unsafe job_id must be rejected: {bad:?}"
            );
        }
        assert!(validate_remote_job_id("job_123.abc-456").is_ok());
    }

    #[test]
    fn cancelled_queued_job_never_transitions_running_or_creates_ghost_project_dir() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let project_dir = tmp.path().join("project-to-delete");
        fs::create_dir_all(&project_dir).expect("mkdir project");
        fs::write(project_dir.join(PROJECT_FILE_NAME), "{}").expect("write zonda.json");

        let manager = MediaJobManager::new();
        let (ws_tx, _ws_rx) = broadcast::channel(16);
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let now = now_rfc3339();
        let job_id = MediaJobId("media-job-queued-1".to_string());

        {
            let mut store = lock_store(&manager.store);
            store.insert_job(
                project_dir.clone(),
                TrackedMediaJobEntry {
                    record: MediaJobRecord {
                        job_id: job_id.clone(),
                        project_dir: project_dir.to_string_lossy().into_owned(),
                        tool_id: "user.test.tool".to_string(),
                        tool_kind: MediaToolKind::ImageGen,
                        backend_kind: MediaToolBackendKind::Subprocess,
                        state: MediaJobState::Queued,
                        created_at: now.clone(),
                        updated_at: now,
                    },
                    cancel_tx,
                    cancel_flag: Arc::clone(&cancel_flag),
                    task_handle: None,
                    video_result: None,
                },
            );
        }

        // Cancel while Queued: transitions to Cancelled immediately and signals cancel_rx.
        let cancel_resp = manager
            .cancel_job(&project_dir, job_id.as_str(), &ws_tx)
            .expect("cancel queued job");
        assert!(cancel_resp.cancelled);
        assert!(matches!(cancel_resp.job.state, MediaJobState::Cancelled));
        assert!(*cancel_rx.borrow());
        assert!(cancel_flag.load(Ordering::Acquire));
        assert!(!manager.has_active_job_for_project(&project_dir));

        // A racing worker calling `update_running_progress(0.0)` must observe `false` and abort
        // before touching the project directory.
        assert!(
            !update_running_progress(
                &manager.store,
                &ws_tx,
                &manager.ws_sequence,
                &project_dir,
                job_id.as_str(),
                0.0,
            ),
            "cancelled queued job must reject transition to Running"
        );
        assert!(matches!(
            manager
                .get_job(&project_dir, job_id.as_str())
                .expect("get cancelled job")
                .job
                .state,
            MediaJobState::Cancelled
        ));

        // Simulate `delete_project_tool`: remove project dir and clear terminal job records.
        fs::remove_dir_all(&project_dir).expect("remove deleted project dir");
        manager.clear_terminal_jobs_for_project(&project_dir);

        assert!(
            !update_running_progress(
                &manager.store,
                &ws_tx,
                &manager.ws_sequence,
                &project_dir,
                job_id.as_str(),
                0.0,
            ),
            "cleared job must also reject transition to Running"
        );

        // Even if `allocate_temp_artifact_path` were invoked directly after deletion (or on a dir
        // lacking `zonda.json`), it must fail without creating `.zonda/cache/media_jobs` or a
        // ghost project directory.
        assert!(
            allocate_temp_artifact_path(&project_dir, "png").is_err(),
            "allocate_temp_artifact_path must fail for deleted project dir"
        );
        assert!(
            !project_dir.exists(),
            "deleted project dir must never be recreated as a ghost directory"
        );
        assert!(
            !project_dir
                .join(INTERNALS_DIR_NAME)
                .join(CACHE_DIR_NAME)
                .join(MEDIA_JOBS_CACHE_DIR_NAME)
                .exists(),
            ".zonda/cache/media_jobs must never be created"
        );

        let empty_dir = tmp.path().join("not-a-project");
        fs::create_dir_all(&empty_dir).expect("mkdir empty_dir");
        assert!(
            allocate_temp_artifact_path(&empty_dir, "png").is_err(),
            "allocate_temp_artifact_path must require existing zonda.json"
        );
        assert!(
            !empty_dir.join(INTERNALS_DIR_NAME).exists(),
            ".zonda must not be created when zonda.json is missing"
        );
    }

    #[test]
    fn validate_url_path_voice_id_rejects_missing_or_unsafe_and_encodes_non_delimiters() {
        let missing = validate_url_path_voice_id(None).expect_err("missing voice_id must fail");
        assert!(
            matches!(missing, DaemonError::InvalidMediaToolRequest { reason } if reason.contains("not provided")),
            "expected clear missing voice_id reason, got {missing:?}"
        );
        let empty = validate_url_path_voice_id(Some("")).expect_err("empty voice_id must fail");
        assert!(matches!(
            empty,
            DaemonError::InvalidMediaToolRequest { .. }
        ));

        for bad in [
            ".",
            "..",
            "a..b",
            "a/b",
            "a\\b",
            "v?foo=bar",
            "v#frag",
            "v%2fescape",
            "evil@host",
            "${secret:k}",
            "voice{x}",
            "has space",
            "ctrl\nchar",
            "café",
        ] {
            assert!(
                matches!(
                    validate_url_path_voice_id(Some(bad)),
                    Err(DaemonError::InvalidMediaToolRequest { .. })
                ),
                "unsafe voice_id must be rejected: {bad:?}"
            );
        }

        assert_eq!(
            validate_url_path_voice_id(Some("21m00Tcm4TlvDq8ikWAM")).expect("plain"),
            "21m00Tcm4TlvDq8ikWAM"
        );
        assert_eq!(
            validate_url_path_voice_id(Some("provider:voice+v2")).expect("encoded"),
            "provider%3Avoice%2Bv2"
        );
        assert!(validate_no_dot_url_path_segments("https://api.example.com/v1/tts/.").is_err());
        assert!(validate_no_dot_url_path_segments("https://api.example.com/v1/./tts").is_err());
        assert!(validate_no_dot_url_path_segments("https://api.example.com/v1/../tts").is_err());
        assert!(validate_no_dot_url_path_segments("https://api.example.com/v1/tts/voice.v2").is_ok());
    }

    #[test]
    fn render_general_subprocess_argv_accepts_max_audio_synth_text_with_flag_prefix() {
        let out_path = Path::new("/tmp/zonda-out.wav");
        let max_text = "A".repeat(zonda_proto::MAX_AUDIO_SYNTH_TEXT_BYTES);
        let mut params = BTreeMap::new();
        params.insert("text".to_string(), Value::String(max_text.clone()));
        let tpl = vec!["--text={text}".to_string(), "{output_path}".to_string()];
        let rendered = render_general_subprocess_argv(&tpl, &params, None, None, &[], out_path)
            .expect("64 KiB text inside --text={text} must render within arg budget");
        assert_eq!(rendered.len(), 2);
        assert_eq!(rendered[0], OsString::from(format!("--text={max_text}")));
    }

    #[test]
    fn build_audio_synth_provenance_params_sanitizes_source_copy_doc_path_and_secrets() {
        let req = AudioSynthRequest {
            text: None,
            copy_doc_path: Some("docs/voiceover.md".to_string()),
            language: "en-US".to_string(),
            tool_id: Some("user.tts.http".to_string()),
            voice_id: Some("voice-sk-live-secret-123".to_string()),
            speed: Some(1.1),
            deliverable_id: None,
            track_id: None,
            timeline_start_ticks: None,
        };
        let redactions = vec!["sk-live-secret-123".to_string()];
        let params = build_audio_synth_provenance_params(
            &req,
            Some("docs/${secret:tts_key}-sk-live-secret-123.md"),
            Ticks::from_millis(500).expect("500ms"),
            &redactions,
        );
        let copy_path_val = params
            .get("source_copy_doc_path")
            .and_then(Value::as_str)
            .expect("source_copy_doc_path present");
        assert!(
            !copy_path_val.contains("${secret:") && !copy_path_val.contains("sk-live-secret-123"),
            "source_copy_doc_path must never persist secret templates or secret values, got: {copy_path_val:?}"
        );
        let voice_val = params
            .get("voice_id")
            .and_then(Value::as_str)
            .expect("voice_id present");
        assert!(
            !voice_val.contains("sk-live-secret-123"),
            "voice_id must redact stored secret substrings, got: {voice_val:?}"
        );
    }

    #[test]
    fn matte_layer_resolution_handles_unique_ambiguous_collision_and_dotdot_ids() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let project_dir = tmp.path().join("matte-unit-proj");
        fs::create_dir_all(project_dir.join("assets")).expect("mkdir assets");
        let asset_file = project_dir.join("assets/photo.png");
        fs::write(&asset_file, b"stub").expect("write stub asset");

        let make_image_layer = |id: &str, media_id: &str| Layer {
            id: id.to_string(),
            name: id.to_string(),
            visible: true,
            locked: false,
            opacity: 1.0,
            transform: zonda_doc::Transform2D::identity(),
            content: LayerKind::Image {
                media_id: media_id.to_string(),
            },
        };

        let mut project = zonda_doc::Project::new("Matte Unit", "en").expect("project");
        project.media.insert(
            "img-1".to_string(),
            zonda_doc::SmartMedia {
                id: "img-1".to_string(),
                kind: MediaKind::Image,
                storage: zonda_doc::MediaStorage::CopiedAsset,
                asset_path: "assets/photo.png".to_string(),
                sha256: "a".repeat(64),
                size_bytes: 4,
                width: 8,
                height: 8,
                duration: None,
            },
        );
        project.media.insert(
            "bad..asset".to_string(),
            zonda_doc::SmartMedia {
                id: "bad..asset".to_string(),
                kind: MediaKind::Image,
                storage: zonda_doc::MediaStorage::CopiedAsset,
                asset_path: "assets/photo.png".to_string(),
                sha256: "b".repeat(64),
                size_bytes: 4,
                width: 8,
                height: 8,
                duration: None,
            },
        );
        project.compositions.insert(
            "comp-1".to_string(),
            zonda_doc::Composition {
                id: "comp-1".to_string(),
                name: "Deck".to_string(),
                body: CompositionKind::Static {
                    pages: vec![
                        Page {
                            id: "page-1".to_string(),
                            name: "P1".to_string(),
                            width: 100,
                            height: 100,
                            background: zonda_doc::ColorRgba::from_u8(255, 255, 255, 255),
                            layers: vec![
                                make_image_layer("unique-layer", "img-1"),
                                make_image_layer("shared-layer", "img-1"),
                                make_image_layer("bad..layer", "img-1"),
                            ],
                        },
                        Page {
                            id: "page-2".to_string(),
                            name: "P2".to_string(),
                            width: 100,
                            height: 100,
                            background: zonda_doc::ColorRgba::from_u8(255, 255, 255, 255),
                            layers: vec![make_image_layer("shared-layer", "img-1")],
                        },
                    ],
                },
            },
        );

        // 1. Unique match with omitted composition_id/page_id resolves unambiguously.
        let (cid, pid, layer) =
            find_matte_layer_target(&project, None, None, "unique-layer").expect("unique match");
        assert_eq!((cid.as_str(), pid.as_str(), layer.id.as_str()), ("comp-1", "page-1", "unique-layer"));

        // 2. Ambiguous match across two pages fails cleanly unless disambiguated.
        let ambig = find_matte_layer_target(&project, None, None, "shared-layer")
            .expect_err("ambiguous layer must fail");
        assert!(matches!(ambig, DaemonError::InvalidMediaToolRequest { .. }));
        let (cid2, pid2, _) =
            find_matte_layer_target(&project, Some("comp-1"), Some("page-2"), "shared-layer")
                .expect("explicit page match");
        assert_eq!((cid2.as_str(), pid2.as_str()), ("comp-1", "page-2"));

        // 3. Collision-free cutout layer ID allocation.
        let mut layers = vec![make_image_layer("hero", "img-1")];
        assert_eq!(allocate_unique_cutout_layer_id("hero", &layers), "hero-cutout");
        layers.push(make_image_layer("hero-cutout", "img-1"));
        assert_eq!(allocate_unique_cutout_layer_id("hero", &layers), "hero-cutout-2");
        layers.push(make_image_layer("hero-cutout-2", "img-1"));
        assert_eq!(allocate_unique_cutout_layer_id("hero", &layers), "hero-cutout-3");

        // 4. Upfront rejection of `..` in resolved asset_id or layer_id prevents post-commit drift.
        let bad_asset_req = zonda_proto::MatteSegmentRequest {
            asset_id: Some("bad..asset".to_string()),
            layer_id: None,
            composition_id: None,
            page_id: None,
            tool_id: None,
            apply_mode: MatteApplyMode::ImportOnly,
            foreground_hint: None,
        };
        assert!(matches!(
            resolve_matte_segment_target(&project_dir, &project, &bad_asset_req),
            Err(DaemonError::InvalidMediaToolRequest { .. })
        ));

        let bad_layer_req = zonda_proto::MatteSegmentRequest {
            asset_id: None,
            layer_id: Some("bad..layer".to_string()),
            composition_id: Some("comp-1".to_string()),
            page_id: Some("page-1".to_string()),
            tool_id: None,
            apply_mode: MatteApplyMode::ReplaceLayerAsset,
            foreground_hint: None,
        };
        assert!(matches!(
            resolve_matte_segment_target(&project_dir, &project, &bad_layer_req),
            Err(DaemonError::InvalidMediaToolRequest { .. })
        ));
    }

    #[test]
    fn build_matte_apply_commands_rechecks_image_layer_kind_at_commit_time() {
        let mut project = zonda_doc::Project::new("Concurrent Mutation", "en").expect("project");
        let text_layer = Layer {
            id: "hero".to_string(),
            name: "Hero".to_string(),
            visible: true,
            locked: false,
            opacity: 1.0,
            transform: zonda_doc::Transform2D::identity(),
            content: LayerKind::Text {
                text: "Mutated concurrently to text".to_string(),
                language: "en".to_string(),
                style: zonda_doc::TextStyle {
                    font_family: "sans-serif".to_string(),
                    font_size: 24.0,
                    font_weight: 400,
                    color: zonda_doc::ColorRgba::from_u8(255, 255, 255, 255),
                    alignment: zonda_doc::TextAlignment::Left,
                    max_width: None,
                },
            },
        };
        project.compositions.insert(
            "comp-1".to_string(),
            zonda_doc::Composition {
                id: "comp-1".to_string(),
                name: "Deck".to_string(),
                body: CompositionKind::Static {
                    pages: vec![Page {
                        id: "page-1".to_string(),
                        name: "P1".to_string(),
                        width: 100,
                        height: 100,
                        background: zonda_doc::ColorRgba::from_u8(0, 0, 0, 255),
                        layers: vec![text_layer],
                    }],
                },
            },
        );

        for mode in [MatteApplyMode::AddLayerAbove, MatteApplyMode::ReplaceLayerAsset] {
            let plan = MatteSegmentJobPlan {
                source_asset_id: "img-1".to_string(),
                apply_mode: mode,
                layer_target: Some(MatteLayerTarget {
                    composition_id: "comp-1".to_string(),
                    page_id: "page-1".to_string(),
                    layer_id: "hero".to_string(),
                }),
                turn_context: None,
                completion_tx: None,
            };
            let err = build_matte_apply_commands(&project, &plan, "cutout-1", "user.rembg")
                .expect_err("non-image target layer must fail at commit time");
            assert!(
                matches!(err, DaemonError::InvalidMediaToolRequest { .. }),
                "expected InvalidMediaToolRequest for {mode:?}, got {err:?}"
            );
        }
    }

    #[test]
    fn json_contains_param_placeholder_ignores_dollar_refs_and_matches_real_placeholders() {
        assert!(json_contains_param_placeholder(
            &json!({"image": "{input_image_base64}"}),
            "input_image_base64"
        ));
        assert!(json_contains_param_placeholder(
            &json!({"items": ["data:image/png;base64,{input_image_base64}"]}),
            "input_image_base64"
        ));
        assert!(json_contains_param_placeholder(
            &json!({"combo": "${secret:KEY}:{input_image_base64}"}),
            "input_image_base64"
        ));
        assert!(!json_contains_param_placeholder(
            &json!({"not_param": "${input_image_base64}"}),
            "input_image_base64"
        ));
        assert!(!json_contains_param_placeholder(
            &json!({"secret": "${secret:input_image_base64}"}),
            "input_image_base64"
        ));
        assert!(!json_contains_param_placeholder(
            &json!({"unclosed": "{input_image_base64"}),
            "input_image_base64"
        ));

        let with_inline = json!({"image": "{input_image_base64}"});
        assert!(!http_submit_requires_inline_image(
            HttpMethod::Get,
            &with_inline
        ));
        assert!(http_submit_requires_inline_image(
            HttpMethod::Post,
            &with_inline
        ));
        assert!(http_submit_requires_inline_image(
            HttpMethod::Put,
            &with_inline
        ));
        assert!(!http_submit_requires_inline_image(
            HttpMethod::Post,
            &json!({"image": "${input_image_base64}"})
        ));
    }

    #[cfg(unix)]
    #[test]
    fn readonly_file_helpers_reject_symlinks_and_fifos_without_blocking() {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;

        let tmp = tempfile::TempDir::new().expect("tempdir");
        let regular = tmp.path().join("regular.png");
        fs::write(&regular, b"hello").expect("write regular");

        let link = tmp.path().join("link.png");
        std::os::unix::fs::symlink(&regular, &link).expect("create symlink");
        let dst = tmp.path().join("staged.png");

        assert!(matches!(
            stage_readonly_input_copy(&link, &dst),
            Err(DaemonError::NotAFile { .. })
        ));
        assert!(matches!(
            read_and_encode_base64_readonly(&link, 1024),
            Err(DaemonError::NotAFile { .. })
        ));

        let fifo = tmp.path().join("pipe.png");
        let c_fifo = CString::new(fifo.as_os_str().as_bytes()).expect("cstring fifo");
        // SAFETY: c_fifo is a valid NUL-terminated path inside our private TempDir.
        let rc = unsafe { libc::mkfifo(c_fifo.as_ptr(), 0o600) };
        assert_eq!(rc, 0, "mkfifo must succeed");

        assert!(matches!(
            stage_readonly_input_copy(&fifo, &dst),
            Err(DaemonError::NotAFile { .. })
        ));
        assert!(matches!(
            read_and_encode_base64_readonly(&fifo, 1024),
            Err(DaemonError::NotAFile { .. })
        ));
    }

    #[test]
    fn validate_image_gen_raster_file_accepts_png_jpg_webp_and_rejects_corrupt_and_unsupported() {
        let tmp = tempfile::TempDir::new().expect("tempdir");

        let mut pixels = Vec::with_capacity(16 * 12 * 4);
        for y in 0..12u8 {
            for x in 0..16u8 {
                pixels.extend_from_slice(&[x * 16, y * 20, 128, 255]);
            }
        }
        let img = zonda_render::RgbaImageBuffer::new(16, 12, pixels).expect("valid buffer");

        // 1. Real encoded PNG passes full pixel decode.
        let png_path = tmp.path().join("sample.png");
        let png_bytes = zonda_render::encode_png_bytes(&img).expect("encode png");
        fs::write(&png_path, &png_bytes).expect("write png");
        let pv = validate_image_gen_raster_file(&png_path, 64 * 1024).expect("valid png must pass");
        assert_eq!((pv.width, pv.height, pv.ext), (16, 12, "png"));
        assert_eq!(pv.sha256, sha256_bytes(&png_bytes));

        // 2. Real encoded JPEG passes full pixel decode.
        let jpg_path = tmp.path().join("sample.jpg");
        let jpg_bytes =
            zonda_render::encode_jpg_bytes(&img, zonda_render::DEFAULT_JPG_QUALITY).expect("jpg");
        fs::write(&jpg_path, &jpg_bytes).expect("write jpg");
        let jv =
            validate_image_gen_raster_file(&jpg_path, 64 * 1024).expect("valid jpeg must pass");
        assert_eq!((jv.width, jv.height, jv.ext), (16, 12, "jpg"));
        assert_eq!(jv.sha256, sha256_bytes(&jpg_bytes));

        // 3. Real encoded WebP passes full pixel decode.
        let webp_path = tmp.path().join("sample.webp");
        let webp_bytes = zonda_render::encode_webp_bytes(&img).expect("encode webp");
        fs::write(&webp_path, &webp_bytes).expect("write webp");
        let wv =
            validate_image_gen_raster_file(&webp_path, 64 * 1024).expect("valid webp must pass");
        assert_eq!((wv.width, wv.height, wv.ext), (16, 12, "webp"));
        assert_eq!(wv.sha256, sha256_bytes(&webp_bytes));

        // 4. Header-only scanless JPEG, bitstream-less WebP, and corrupt-IDAT PNG are REJECTED.
        let scanless_jpg_path = tmp.path().join("scanless.jpg");
        let scanless_jpg: Vec<u8> = vec![
            0xFF, 0xD8, // SOI
            0xFF, 0xC0, 0x00, 0x0B, // SOF0, len=11
            0x08, // 8-bit precision
            0x00, 0x0C, // height = 12
            0x00, 0x10, // width = 16
            0x01, 0x01, 0x11, 0x00, // 1 component
            0xFF, 0xD9, // EOI without SOS/scan data
        ];
        fs::write(&scanless_jpg_path, &scanless_jpg).expect("write scanless jpg");
        assert!(
            validate_image_gen_raster_file(&scanless_jpg_path, 64 * 1024).is_err(),
            "scanless JPEG without scan data must be rejected by full decode"
        );

        let header_only_webp_path = tmp.path().join("header_only.webp");
        let mut header_only_webp = Vec::new();
        header_only_webp.extend_from_slice(b"RIFF");
        header_only_webp.extend_from_slice(&22u32.to_le_bytes());
        header_only_webp.extend_from_slice(b"WEBP");
        header_only_webp.extend_from_slice(b"VP8X");
        header_only_webp.extend_from_slice(&10u32.to_le_bytes());
        header_only_webp.extend_from_slice(&[0u8; 4]);
        header_only_webp.extend_from_slice(&[19, 0, 0]);
        header_only_webp.extend_from_slice(&[9, 0, 0]);
        fs::write(&header_only_webp_path, &header_only_webp).expect("write header-only webp");
        assert!(
            validate_image_gen_raster_file(&header_only_webp_path, 64 * 1024).is_err(),
            "bitstream-less WebP VP8X must be rejected by full decode"
        );

        let corrupt_png_path = tmp.path().join("corrupt.png");
        let mut corrupt_png = png_bytes.clone();
        // Flip bytes inside IDAT payload / CRC after the 33-byte PNG signature + IHDR chunk.
        if corrupt_png.len() > 48 {
            corrupt_png[44] ^= 0xFF;
            corrupt_png[45] ^= 0xAA;
        }
        fs::write(&corrupt_png_path, &corrupt_png).expect("write corrupt png");
        assert!(
            validate_image_gen_raster_file(&corrupt_png_path, 64 * 1024).is_err(),
            "PNG with corrupt IDAT must be rejected by full decode"
        );

        // 5. Oversized byte ceiling rejected.
        assert!(
            validate_image_gen_raster_file(&webp_path, 4).is_err(),
            "file exceeding max_artifact_bytes must fail"
        );

        // 6. GIF, BMP, SVG, and empty files are strictly rejected for image_gen.
        let gif_path = tmp.path().join("bad.gif");
        fs::write(&gif_path, b"GIF89a\x04\x00\x04\x00\x00\x00\x00").expect("write gif");
        assert!(validate_image_gen_raster_file(&gif_path, 4096).is_err());

        let bmp_path = tmp.path().join("bad.bmp");
        let mut bmp = vec![0u8; 54];
        bmp[0] = b'B';
        bmp[1] = b'M';
        bmp[14] = 40;
        bmp[18] = 4;
        bmp[22] = 4;
        fs::write(&bmp_path, &bmp).expect("write bmp");
        assert!(validate_image_gen_raster_file(&bmp_path, 4096).is_err());

        let svg_path = tmp.path().join("bad.svg");
        fs::write(&svg_path, b"<svg xmlns='http://www.w3.org/2000/svg'></svg>").expect("write svg");
        assert!(validate_image_gen_raster_file(&svg_path, 4096).is_err());

        let empty_path = tmp.path().join("empty.png");
        fs::write(&empty_path, b"").expect("write empty");
        assert!(validate_image_gen_raster_file(&empty_path, 4096).is_err());
    }

    #[test]
    fn optional_unset_placeholders_are_omitted_for_starter_image_gen_templates() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let secret_store = UserSecretStore::load_from_config_dir(tmp.path()).expect("store");
        let mut redactions = Vec::new();

        let minimal_req = ImageGenRequest {
            tool_id: None,
            prompt: "editorial ceramic vase".to_string(),
            negative_prompt: None,
            width: None,
            height: None,
            aspect_ratio: None,
            seed: None,
            reference_asset_ids: Vec::new(),
            placement: None,
        };
        let (min_params, _) = build_image_gen_param_maps(&minimal_req);

        // 1. BYOK HTTP starter template omits unset optional keys instead of sending `""`.
        let byok = zonda_plugin::starter_image_gen_byok_manifest();
        let MediaToolBackend::HttpAsync(http_cfg) = byok.effective_backend() else {
            panic!("expected HttpAsync backend");
        };
        let rendered_min_body = render_body_template(
            &http_cfg.submit.body_template,
            &min_params,
            &secret_store,
            &mut redactions,
        )
        .expect("render minimal BYOK body");
        assert_eq!(
            rendered_min_body,
            serde_json::json!({ "prompt": "editorial ceramic vase" }),
            "unset optional fields must be omitted from JSON submit body"
        );

        // 2. Local CLI starter template omits unset `--flag {param}` pairs cleanly.
        let local = zonda_plugin::starter_image_gen_local_manifest();
        let MediaToolBackend::Subprocess(sub_cfg) = local.effective_backend() else {
            panic!("expected Subprocess backend");
        };
        let out_path = tmp.path().join("out.png");
        let rendered_min_argv =
            render_general_subprocess_argv(&sub_cfg.args_template, &min_params, None, None, &[], &out_path)
                .expect("render minimal local argv");
        let min_strings: Vec<String> = rendered_min_argv
            .into_iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            min_strings,
            vec![
                "--prompt".to_string(),
                "editorial ceramic vase".to_string(),
                "--output".to_string(),
                out_path.to_string_lossy().into_owned(),
            ],
            "unset optional CLI flags must be omitted instead of passing empty strings"
        );

        // 3. When optional parameters ARE provided, both templates preserve typed values and flags.
        let full_req = ImageGenRequest {
            tool_id: None,
            prompt: "editorial ceramic vase".to_string(),
            negative_prompt: Some("blurry".to_string()),
            width: Some(1024),
            height: Some(768),
            aspect_ratio: Some("4:3".to_string()),
            seed: Some(42),
            reference_asset_ids: Vec::new(),
            placement: None,
        };
        let (full_params, _) = build_image_gen_param_maps(&full_req);
        let rendered_full_body = render_body_template(
            &http_cfg.submit.body_template,
            &full_params,
            &secret_store,
            &mut redactions,
        )
        .expect("render full BYOK body");
        assert_eq!(
            rendered_full_body,
            serde_json::json!({
                "prompt": "editorial ceramic vase",
                "negative_prompt": "blurry",
                "width": 1024,
                "height": 768,
                "aspect_ratio": "4:3",
                "seed": 42
            })
        );

        let rendered_full_argv =
            render_general_subprocess_argv(&sub_cfg.args_template, &full_params, None, None, &[], &out_path)
                .expect("render full local argv");
        let full_strings: Vec<String> = rendered_full_argv
            .into_iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            full_strings,
            vec![
                "--prompt".to_string(),
                "editorial ceramic vase".to_string(),
                "--negative-prompt".to_string(),
                "blurry".to_string(),
                "--width".to_string(),
                "1024".to_string(),
                "--height".to_string(),
                "768".to_string(),
                "--aspect-ratio".to_string(),
                "4:3".to_string(),
                "--seed".to_string(),
                "42".to_string(),
                "--output".to_string(),
                out_path.to_string_lossy().into_owned(),
            ]
        );
    }

    #[tokio::test]
    async fn http_async_voice_id_in_submit_url_executes_and_generic_start_rejects_audio_synth() {
        use std::sync::{Arc as StdArc, Mutex as StdMutex};

        use zonda_plugin::{
            HttpAsyncBackendConfig, HttpEndpointPolicy, HttpMethod, HttpResultSpec, HttpSubmitSpec,
            MEDIA_TOOL_MANIFEST_FILE_NAME, MediaToolBackend, MediaToolManifest,
            MediaToolOutputFormat, PLUGIN_MANIFEST_SCHEMA_VERSION,
        };

        use crate::client::DaemonClient;
        use crate::server::{DaemonConfig, start_daemon_with_http_policy};

        fn encode_base64_std(bytes: &[u8]) -> String {
            const TABLE: &[u8; 64] =
                b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
            let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
            for chunk in bytes.chunks(3) {
                let b0 = u32::from(chunk[0]);
                let b1 = u32::from(chunk.get(1).copied().unwrap_or(0));
                let b2 = u32::from(chunk.get(2).copied().unwrap_or(0));
                let n = (b0 << 16) | (b1 << 8) | b2;
                out.push(char::from(TABLE[((n >> 18) & 0x3f) as usize]));
                out.push(char::from(TABLE[((n >> 12) & 0x3f) as usize]));
                if chunk.len() > 1 {
                    out.push(char::from(TABLE[((n >> 6) & 0x3f) as usize]));
                } else {
                    out.push('=');
                }
                if chunk.len() > 2 {
                    out.push(char::from(TABLE[(n & 0x3f) as usize]));
                } else {
                    out.push('=');
                }
            }
            out
        }

        // Build a minimal valid 16-bit PCM mono 16kHz 250ms WAV payload.
        let sample_rate: u32 = 16_000;
        let num_samples: u32 = sample_rate / 4;
        let data_bytes: u32 = num_samples * 2;
        let mut wav = Vec::with_capacity((44 + data_bytes) as usize);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&sample_rate.to_le_bytes());
        wav.extend_from_slice(&(sample_rate * 2).to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_bytes.to_le_bytes());
        wav.resize(44 + data_bytes as usize, 0);
        let wav_b64 = encode_base64_std(&wav);

        // Start a minimal mock TTS HTTP server capturing the exact request path.
        let seen_paths: StdArc<StdMutex<Vec<String>>> = StdArc::new(StdMutex::new(Vec::new()));
        let seen_paths_srv = StdArc::clone(&seen_paths);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock tts server");
        let port = listener.local_addr().expect("local addr").port();
        let response_json = serde_json::to_string(&json!({ "audio_base64": wav_b64 }))
            .expect("encode mock json");
        let server_task = tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = vec![0u8; 4096];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req_text = String::from_utf8_lossy(&buf[..n]);
                if let Some(path) = req_text
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                {
                    seen_paths_srv
                        .lock()
                        .expect("lock seen_paths")
                        .push(path.to_string());
                }
                let http_resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    response_json.len(),
                    response_json
                );
                let _ = stream.write_all(http_resp.as_bytes()).await;
            }
        });

        let tmp = tempfile::TempDir::new().expect("tempdir");
        let rt_dir = tmp.path().join("rt");
        let cfg_dir = tmp.path().join("cfg");
        let projects_dir = tmp.path().join("projects");
        let plugin_dir = cfg_dir.join("plugins").join("mock-voice-url-tts");
        fs::create_dir_all(&plugin_dir).expect("mkdir plugin");

        let tool_manifest = MediaToolManifest {
            schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
            id: "user.voice-url-tts.synth".to_string(),
            name: "Voice URL Synth".to_string(),
            version: "0.1.0".to_string(),
            description: Some("Mock HTTP TTS using {voice_id} in submit.url".to_string()),
            kind: MediaToolKind::AudioSynth,
            binary: String::new(),
            args_template: Vec::new(),
            output_format: MediaToolOutputFormat::BinaryArtifact,
            timeout_ms: 10_000,
            max_output_bytes: 1024 * 1024,
            default_model_path: None,
            backend: Some(MediaToolBackend::HttpAsync(HttpAsyncBackendConfig {
                submit: HttpSubmitSpec {
                    url: format!("http://127.0.0.1:{port}/v1/tts/{{voice_id}}"),
                    method: HttpMethod::Post,
                    headers: BTreeMap::new(),
                    body_template: json!({ "text": "{text}", "language": "{language}" }),
                    job_id_path: None,
                },
                poll: None,
                result: HttpResultSpec {
                    result_url_path: None,
                    result_base64_path: Some("audio_base64".to_string()),
                    output_extension: "wav".to_string(),
                },
                timeout_ms: 10_000,
                max_response_bytes: 1024 * 1024,
                max_download_bytes: 2 * 1024 * 1024,
            })),
        };
        fs::write(
            plugin_dir.join(MEDIA_TOOL_MANIFEST_FILE_NAME),
            serde_json::to_string_pretty(&tool_manifest).expect("serialize tool manifest"),
        )
        .expect("write media_tool.json");

        let daemon = start_daemon_with_http_policy(
            DaemonConfig {
                bind_addr: "127.0.0.1:0".parse().expect("addr"),
                runtime_dir: rt_dir,
                config_dir: Some(cfg_dir.clone()),
                projects_dir: Some(projects_dir.clone()),
            },
            HttpEndpointPolicy::allow_loopback_for_tests(),
        )
        .await
        .expect("start daemon");
        let client = DaemonClient::from_discovery(daemon.discovery().clone());
        let project_dir = projects_dir.join("voice-url-proj");
        let _ = client
            .new_project(
                "Voice URL Project",
                Some(&project_dir),
                Some(&cfg_dir),
                Some(&projects_dir),
            )
            .await
            .expect("create project");

        // 1. Generic POST /v1/media-jobs/start must reject MediaToolKind::AudioSynth.
        let generic_err = client
            .start_media_job(&MediaJobStartRequest {
                project_dir: project_dir.to_string_lossy().into_owned(),
                tool_id: "user.voice-url-tts.synth".to_string(),
                media_id: None,
                params: BTreeMap::from([("text".to_string(), json!("hello"))]),
                config_dir: Some(cfg_dir.to_string_lossy().into_owned()),
            })
            .await
            .expect_err("generic start_media_job must reject AudioSynth tools");
        assert!(
            generic_err.to_string().contains("audio_synth")
                || generic_err.to_string().contains("audio-synth"),
            "unexpected generic start rejection error: {generic_err}"
        );

        // 2. Missing voice_id when submit.url contains {voice_id} fails with clear error.
        let missing_voice_err = client
            .audio_synth(
                &project_dir,
                &AudioSynthRequest {
                    text: Some("No voice id".to_string()),
                    copy_doc_path: None,
                    language: "en".to_string(),
                    tool_id: Some("user.voice-url-tts.synth".to_string()),
                    voice_id: None,
                    speed: None,
                    deliverable_id: None,
                    track_id: None,
                    timeline_start_ticks: None,
                },
                Some(&cfg_dir),
            )
            .await
            .expect_err("missing voice_id for {voice_id} submit.url must fail");
        assert!(
            missing_voice_err.to_string().contains("voice_id"),
            "expected clear missing voice_id error, got: {missing_voice_err}"
        );

        // 3. Valid voice_id with `:` and `+` is percent-encoded cleanly into submit.url path.
        let ok_resp = client
            .audio_synth(
                &project_dir,
                &AudioSynthRequest {
                    text: Some("Voice in URL path".to_string()),
                    copy_doc_path: None,
                    language: "en".to_string(),
                    tool_id: Some("user.voice-url-tts.synth".to_string()),
                    voice_id: Some("provider:voice+v2".to_string()),
                    speed: None,
                    deliverable_id: None,
                    track_id: None,
                    timeline_start_ticks: None,
                },
                Some(&cfg_dir),
            )
            .await
            .expect("audio_synth with {voice_id} in submit.url must succeed");
        assert_eq!(
            ok_resp.result.duration_ticks,
            Ticks::from_millis(250).expect("250ms")
        );
        let paths = seen_paths.lock().expect("lock seen_paths").clone();
        assert_eq!(paths, vec!["/v1/tts/provider%3Avoice%2Bv2".to_string()]);

        daemon.shutdown().await.expect("shutdown daemon");
        server_task.abort();
    }

    #[tokio::test]
    async fn http_async_accepts_slovak_voice_ids_and_key_shaped_provider_job_ids() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind http");
        let addr = listener.local_addr().expect("local addr");
        let router = axum::Router::new()
            .route(
                "/tts/sk-lukas",
                axum::routing::post(|| async {
                    axum::Json(json!({ "id": "sk-0123456789abcdef0123456789abcdef" }))
                }),
            )
            .route(
                "/jobs/sk-0123456789abcdef0123456789abcdef",
                axum::routing::get(|| async {
                    axum::Json(json!({ "status": "done", "audio": "UklGRg==" }))
                }),
            );
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        let cfg = HttpAsyncBackendConfig {
            submit: zonda_plugin::HttpSubmitSpec {
                url: format!("http://{addr}/tts/{{voice_id}}"),
                method: HttpMethod::Post,
                headers: BTreeMap::new(),
                body_template: json!({}),
                job_id_path: Some("id".to_string()),
            },
            poll: Some(zonda_plugin::HttpPollSpec {
                url_template: format!("http://{addr}/jobs/{{job_id}}"),
                method: HttpMethod::Get,
                headers: BTreeMap::new(),
                interval_ms: 100,
                max_attempts: 1,
                status_path: "status".to_string(),
                progress_path: None,
                succeeded_values: vec!["done".to_string()],
                failed_values: vec!["failed".to_string()],
                error_path: None,
            }),
            result: zonda_plugin::HttpResultSpec {
                result_url_path: None,
                result_base64_path: Some("audio".to_string()),
                output_extension: "wav".to_string(),
            },
            timeout_ms: 10_000,
            max_response_bytes: 1024 * 1024,
            max_download_bytes: 1024 * 1024,
        };
        let project = tempfile::TempDir::new().expect("tempdir");
        fs::write(project.path().join(PROJECT_FILE_NAME), "{}").expect("write zonda.json");
        let (_cancel_tx, cancel_rx) = watch::channel(false);
        let mut env = HttpAsyncExecEnv {
            canonical_dir: project.path(),
            http_policy: HttpEndpointPolicy::allow_loopback_for_tests(),
            cancel_rx,
            on_progress: |_| true,
        };

        let outcome = execute_http_async_job_with_env(
            &mut env,
            MediaToolKind::AudioSynth,
            &cfg,
            &BTreeMap::from([("voice_id".to_string(), json!("sk-lukas"))]),
            None,
            ResolvedVideoRefPaths::default(),
            &UserSecretStore::new(),
            &mut Vec::new(),
        )
        .await;
        server.abort();
        assert!(
            matches!(outcome, Ok(ExecutionOutcome::Artifact(_))),
            "these ids must not fail the job: {:?}",
            outcome.err()
        );
    }

    #[tokio::test]
    async fn http_async_refuses_to_send_a_key_pasted_as_voice_id() {
        for url in [
            "http://127.0.0.1:9/tts/{voice_id}",
            "http://127.0.0.1:9/tts?voice={voice_id}",
        ] {
            let cfg = HttpAsyncBackendConfig {
                submit: zonda_plugin::HttpSubmitSpec {
                    url: url.to_string(),
                    method: HttpMethod::Post,
                    headers: BTreeMap::new(),
                    body_template: json!({}),
                    job_id_path: None,
                },
                poll: None,
                result: zonda_plugin::HttpResultSpec {
                    result_url_path: None,
                    result_base64_path: Some("audio".to_string()),
                    output_extension: "wav".to_string(),
                },
                timeout_ms: 10_000,
                max_response_bytes: 1024 * 1024,
                max_download_bytes: 1024 * 1024,
            };
            let project = tempfile::TempDir::new().expect("tempdir");
            let (_cancel_tx, cancel_rx) = watch::channel(false);
            let mut env = HttpAsyncExecEnv {
                canonical_dir: project.path(),
                http_policy: HttpEndpointPolicy::allow_loopback_for_tests(),
                cancel_rx,
                on_progress: |_| true,
            };
            let outcome = execute_http_async_job_with_env(
                &mut env,
                MediaToolKind::AudioSynth,
                &cfg,
                &BTreeMap::from([(
                    "voice_id".to_string(),
                    json!("sk-live-FAKE0000FAKE0000FAKE"),
                )]),
                None,
                ResolvedVideoRefPaths::default(),
                &UserSecretStore::new(),
                &mut Vec::new(),
            )
            .await;
            // A request that was sent would fail with `Transport` instead: nothing listens there.
            let err = outcome.err().expect("key-shaped voice_id must be refused");
            assert!(matches!(err, DaemonError::Plugin(_)), "`{url}`: {err:?}");
            assert!(!err.to_string().contains("FAKE0000"), "error echoed the key");
        }
    }

    #[tokio::test]
    async fn http_async_image_gen_aborts_download_over_25_mib_before_writing_temp_file() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let project_dir = tmp.path().join("proj");
        fs::create_dir_all(&project_dir).expect("mkdir proj");
        fs::write(project_dir.join(PROJECT_FILE_NAME), "{}").expect("write zonda.json");

        // Local HTTP server: POST /submit returns a download URL whose GET response streams 26 MiB.
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind http");
        let addr = listener.local_addr().expect("local addr");
        let submit_url = format!("http://{addr}/submit");
        let download_url = format!("http://{addr}/oversized.png");
        let download_url_for_srv = download_url.clone();

        let srv = tokio::spawn(async move {
            for _ in 0..2 {
                let Ok((mut stream, _)) = listener.accept().await else {
                    return;
                };
                let mut req_buf = Vec::new();
                let mut tmp_buf = [0u8; 1024];
                while !req_buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    let Ok(n) = stream.read(&mut tmp_buf).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    req_buf.extend_from_slice(&tmp_buf[..n]);
                }
                let head = String::from_utf8_lossy(&req_buf);
                if head.starts_with("POST /submit") {
                    let body = serde_json::json!({
                        "output": { "url": download_url_for_srv }
                    })
                    .to_string();
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                    let _ = stream.shutdown().await;
                } else {
                    let total_bytes: usize = 26 * 1024 * 1024;
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {total_bytes}\r\nConnection: close\r\n\r\n"
                    );
                    if stream.write_all(header.as_bytes()).await.is_err() {
                        return;
                    }
                    let chunk = vec![0x42u8; 64 * 1024];
                    let mut sent = 0usize;
                    while sent < total_bytes {
                        let to_send = (total_bytes - sent).min(chunk.len());
                        if stream.write_all(&chunk[..to_send]).await.is_err() {
                            break;
                        }
                        sent += to_send;
                    }
                    let _ = stream.shutdown().await;
                }
            }
        });

        // Manifest explicitly requests a 64 MiB download limit, but ImageGen must clamp to 25 MiB
        // BEFORE reading the HTTP response body or creating any temporary file on disk.
        let cfg = zonda_plugin::HttpAsyncBackendConfig {
            submit: zonda_plugin::HttpSubmitSpec {
                url: submit_url,
                method: HttpMethod::Post,
                headers: BTreeMap::new(),
                body_template: serde_json::json!({ "prompt": "{prompt}" }),
                job_id_path: None,
            },
            poll: None,
            result: zonda_plugin::HttpResultSpec {
                result_url_path: Some("output.url".to_string()),
                result_base64_path: None,
                output_extension: "png".to_string(),
            },
            timeout_ms: 15_000,
            max_response_bytes: 1024 * 1024,
            max_download_bytes: 64 * 1024 * 1024,
        };

        let mut params = BTreeMap::new();
        params.insert("prompt".to_string(), serde_json::json!("giant test"));
        let store = UserSecretStore::new();
        let mut redactions = Vec::new();
        let (_cancel_tx, cancel_rx) = watch::channel(false);
        let mut env = HttpAsyncExecEnv {
            canonical_dir: &project_dir,
            http_policy: HttpEndpointPolicy::allow_loopback_for_tests(),
            cancel_rx,
            on_progress: |_| true,
        };

        let outcome = execute_http_async_job_with_env(
            &mut env,
            MediaToolKind::ImageGen,
            &cfg,
            &params,
            None,
            ResolvedVideoRefPaths::default(),
            &store,
            &mut redactions,
        )
        .await;
        let _ = srv.await;

        let err = outcome.err();
        assert!(
            matches!(
                err,
                Some(DaemonError::PayloadTooLarge { max, .. }) if max == MAX_COPY_IMPORT_BYTES as usize
            ),
            "ImageGen HTTP download > 25 MiB must abort mid-stream with PayloadTooLarge(25 MiB), got: {err:?}"
        );

        let cache_dir = project_dir
            .join(INTERNALS_DIR_NAME)
            .join(CACHE_DIR_NAME)
            .join(MEDIA_JOBS_CACHE_DIR_NAME);
        assert!(
            !cache_dir.exists(),
            "aborted oversized HTTP download must never create or write temporary files in .zonda/cache/media_jobs"
        );
    }

    #[test]
    fn untrusted_reference_paths_param_is_rejected_and_never_expanded_in_subprocess_argv() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let out_path = tmp.path().join("out.png");

        // 1. Generic start_job caller param validation rejects every reserved host path key.
        for reserved in RESERVED_HOST_PATH_PLACEHOLDER_KEYS {
            let mut attacker_params = BTreeMap::new();
            attacker_params.insert(reserved.to_string(), json!("/etc/passwd"));
            let err = validate_caller_media_job_params(&attacker_params);
            assert!(
                matches!(err, Err(DaemonError::InvalidMediaToolRequest { .. })),
                "caller params containing reserved host path key `{reserved}` must be rejected, got: {err:?}"
            );
        }

        // 2. Even if an untrusted `params["reference_paths"]` entry were somehow passed into
        // `render_general_subprocess_argv`, `{reference_paths}` NEVER reads `params`:
        // - Optional `--reference-paths {reference_paths}` is omitted when host `reference_paths` is empty.
        let mut injected_params = BTreeMap::new();
        injected_params.insert("prompt".to_string(), json!("safe prompt"));
        injected_params.insert("reference_paths".to_string(), json!("/etc/passwd,/root/.ssh/id_rsa"));

        let opt_template = vec![
            "--prompt".to_string(),
            "{prompt}".to_string(),
            "--reference-paths".to_string(),
            "{reference_paths}".to_string(),
            "--out".to_string(),
            "{output_path}".to_string(),
        ];
        let rendered_empty_refs = render_general_subprocess_argv(
            &opt_template,
            &injected_params,
            None,
            None,
            &[],
            &out_path,
        )
        .expect("optional flag with empty host reference_paths must omit flag cleanly");
        let rendered_strings: Vec<String> = rendered_empty_refs
            .into_iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            rendered_strings,
            vec![
                "--prompt".to_string(),
                "safe prompt".to_string(),
                "--out".to_string(),
                out_path.to_string_lossy().into_owned(),
            ],
            "untrusted params[reference_paths] must never leak into rendered argv"
        );

        // - Inline `refs={reference_paths}` with empty host `reference_paths` fails closed
        //   instead of expanding attacker `params["reference_paths"]`.
        let inline_template = vec!["refs={reference_paths}".to_string()];
        let inline_err = render_general_subprocess_argv(
            &inline_template,
            &injected_params,
            None,
            None,
            &[],
            &out_path,
        );
        assert!(
            matches!(inline_err, Err(DaemonError::InvalidMediaToolRequest { .. })),
            "inline {{reference_paths}} with empty host slice must fail closed, got: {inline_err:?}"
        );

        // 3. When host-validated `reference_paths` are supplied, ONLY those paths are expanded.
        let ref_a = tmp.path().join("ref_a.png");
        let ref_b = tmp.path().join("ref_b.png");
        let rendered_with_refs = render_general_subprocess_argv(
            &opt_template,
            &injected_params,
            None,
            None,
            &[ref_a.clone(), ref_b.clone()],
            &out_path,
        )
        .expect("host-validated reference_paths must render cleanly");
        let with_refs_strings: Vec<String> = rendered_with_refs
            .into_iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect();
        let expected_joined = format!("{},{}", ref_a.display(), ref_b.display());
        assert_eq!(
            with_refs_strings,
            vec![
                "--prompt".to_string(),
                "safe prompt".to_string(),
                "--reference-paths".to_string(),
                expected_joined,
                "--out".to_string(),
                out_path.to_string_lossy().into_owned(),
            ]
        );
    }

    #[test]
    fn render_general_subprocess_argv_video_ref_paths_never_read_caller_params() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let out_path = tmp.path().join("out.mp4");
        let mut malicious_params = BTreeMap::new();
        malicious_params.insert(
            "reference_image_path".to_string(),
            json!("../../../other-project/assets/secret.png"),
        );
        malicious_params.insert("end_frame_path".to_string(), json!("/etc/passwd"));
        let ref_tpl = vec![
            "--ref".to_string(),
            "{reference_image_path}".to_string(),
            "--end".to_string(),
            "{end_frame_path}".to_string(),
            "--inline".to_string(),
            "a={reference_image_path};b={end_frame_path}".to_string(),
        ];
        let rendered_no_host = render_general_subprocess_argv_with_video_refs(
            &ref_tpl,
            &malicious_params,
            None,
            None,
            &[],
            ResolvedVideoRefPaths::default(),
            &out_path,
        )
        .expect("render with empty host paths");
        for arg in &rendered_no_host {
            let s = arg.to_string_lossy();
            assert!(!s.contains("secret.png"), "attacker ref path leaked: {s}");
            assert!(!s.contains("/etc/passwd"), "attacker end path leaked: {s}");
        }
        assert_eq!(rendered_no_host[1], OsString::from(""));
        assert_eq!(rendered_no_host[3], OsString::from(""));
        assert_eq!(rendered_no_host[5], OsString::from("a=;b="));

        let host_paths = ResolvedVideoRefPaths {
            reference_image_path: Some(Path::new("/safe/project/assets/ref.png")),
            end_frame_path: Some(Path::new("/safe/project/assets/end.png")),
            input_image_path: None,
            mask_path: None,
        };
        let rendered_host = render_general_subprocess_argv_with_video_refs(
            &ref_tpl,
            &malicious_params,
            None,
            None,
            &[],
            host_paths,
            &out_path,
        )
        .expect("render with host paths");
        assert_eq!(
            rendered_host[1],
            OsString::from("/safe/project/assets/ref.png")
        );
        assert_eq!(
            rendered_host[3],
            OsString::from("/safe/project/assets/end.png")
        );
        assert_eq!(
            rendered_host[5],
            OsString::from("a=/safe/project/assets/ref.png;b=/safe/project/assets/end.png")
        );
    }

    #[test]
    fn sanitize_generated_clip_name_redacts_secrets_and_secret_refs() {
        let redactions = vec!["sk-super-secret-token-999".to_string()];
        let from_raw = sanitize_generated_clip_name(
            "Orbit shot using sk-super-secret-token-999 now",
            &redactions,
            "media-fallback",
        );
        assert!(!from_raw.contains("sk-super-secret-token-999"));
        assert!(from_raw.contains("[REDACTED]"));

        let from_secret_ref = sanitize_generated_clip_name(
            "Use ${secret:VIDEO_GEN_API_KEY} please",
            &redactions,
            "media-fallback",
        );
        assert_eq!(from_secret_ref, "media-fallback");

        let from_env_ref = sanitize_generated_clip_name(
            "Use ${env:RUNWAY_KEY} please",
            &redactions,
            "media-fallback",
        );
        assert_eq!(from_env_ref, "media-fallback");
    }

    #[test]
    fn video_gen_id_allocators_avoid_cross_track_collisions() {
        let timeline = zonda_doc::Timeline {
            width: 1280,
            height: 720,
            background: zonda_doc::ColorRgba {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 1.0,
            },
            frame_rate: FrameRate::new(24, 1).expect("24fps"),
            duration: Ticks::from_seconds(10).expect("10s"),
            tracks: vec![Track {
                id: "track-audio-gen-1".to_string(),
                name: "Existing Video Track Wearing Audio Name".to_string(),
                kind: TrackKind::Video,
                visible: true,
                clips: vec![Clip {
                    id: "aclip-vid1".to_string(),
                    name: "Colliding Video Clip".to_string(),
                    media_id: "vid1".to_string(),
                    timeline_in: Ticks::ZERO,
                    duration: Ticks::from_seconds(1).expect("1s"),
                    source_in: Ticks::ZERO,
                    playback_rate: Rational::ONE,
                    opacity: 1.0,
                    transform: Transform2D::identity(),
                }],
            }],
        };

        let audio_tracks = vec![AudioTrack {
            id: "track-video-gen-1".to_string(),
            name: "Existing Audio Track Wearing Video Name".to_string(),
            gain: 1.0,
            muted: false,
            clips: vec![AudioClip {
                id: "clip-vid1".to_string(),
                name: "Colliding Audio Clip".to_string(),
                media_id: "vid1".to_string(),
                timeline_in: Ticks::ZERO,
                duration: Ticks::from_seconds(1).expect("1s"),
                source_in: Ticks::ZERO,
                playback_rate: Rational::ONE,
                gain: 1.0,
                muted: false,
            }],
        }];

        assert_eq!(
            allocate_unique_video_clip_id(&timeline, &audio_tracks, "vid1"),
            "clip-vid1-2"
        );
        assert_eq!(
            allocate_unique_video_gen_audio_clip_id(&timeline, &audio_tracks, "vid1"),
            "aclip-vid1-2"
        );
        assert_eq!(
            allocate_unique_video_track_id(&timeline, &audio_tracks),
            "track-video-gen-2"
        );
        assert_eq!(
            allocate_unique_audio_track_id(&timeline, &audio_tracks),
            "track-audio-gen-2"
        );
    }

    #[tokio::test]
    async fn generic_start_job_rejects_disallowed_extensions_and_path_injection_upfront() {
        use std::sync::atomic::AtomicUsize;

        use axum::{Router, routing::get, routing::post};
        use zonda_plugin::{
            HttpResultSpec, HttpSubmitSpec, MEDIA_TOOL_MANIFEST_FILE_NAME,
            MediaToolOutputFormat, PLUGIN_MANIFEST_SCHEMA_VERSION,
        };

        let tmp = tempfile::TempDir::new().expect("tempdir");
        let project_dir = tmp.path().join("proj");
        let runtime_dir = tmp.path().join("rt");
        let config_dir = tmp.path().join("cfg");
        fs::create_dir_all(&project_dir).expect("mkdir proj");
        fs::create_dir_all(&runtime_dir).expect("mkdir rt");
        fs::create_dir_all(&config_dir).expect("mkdir cfg");

        let proj =
            zonda_doc::Project::new("VideoGen Ext Guard", "2026-12-21T00:00:00Z").expect("project");
        zonda_doc::save_project_dir(&project_dir, &proj).expect("save zonda.json");

        let mp4_fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/v1_bt709_quads.mp4");
        let mp4_bytes = Arc::new(fs::read(&mp4_fixture).expect("read valid mp4 fixture"));
        let http_hits = Arc::new(AtomicUsize::new(0));

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock server");
        let mock_addr = listener.local_addr().expect("local addr");
        let mock_base = format!("http://{mock_addr}");
        let dl_url = format!("{mock_base}/artifact.html");
        let dl_bytes = Arc::clone(&mp4_bytes);
        let hits_submit = Arc::clone(&http_hits);
        let hits_dl = Arc::clone(&http_hits);
        let router = Router::new()
            .route(
                "/submit",
                post(move || {
                    hits_submit.fetch_add(1, Ordering::SeqCst);
                    let url = dl_url.clone();
                    async move { axum::Json(serde_json::json!({ "url": url })) }
                }),
            )
            .route(
                "/artifact.html",
                get(move || {
                    hits_dl.fetch_add(1, Ordering::SeqCst);
                    let bytes = Arc::clone(&dl_bytes);
                    async move { bytes.as_ref().clone() }
                }),
            );
        let mock_task = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        let plugins_root = config_dir.join("plugins");

        // 1. HttpAsync VideoGen tool with disallowed output_extension `html`.
        let bad_html_tool = MediaToolManifest {
            schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
            id: "untrusted.video.html".to_string(),
            name: "Untrusted Video HTML".to_string(),
            version: "0.1.0".to_string(),
            description: None,
            kind: MediaToolKind::VideoGen,
            binary: String::new(),
            args_template: Vec::new(),
            timeout_ms: 30_000,
            max_output_bytes: 1024 * 1024,
            output_format: MediaToolOutputFormat::BinaryArtifact,
            default_model_path: None,
            backend: Some(MediaToolBackend::HttpAsync(HttpAsyncBackendConfig {
                submit: HttpSubmitSpec {
                    url: format!("{mock_base}/submit"),
                    method: HttpMethod::Post,
                    headers: BTreeMap::new(),
                    body_template: serde_json::json!({ "prompt": "{prompt}" }),
                    job_id_path: None,
                },
                poll: None,
                result: HttpResultSpec {
                    result_url_path: Some("url".to_string()),
                    result_base64_path: None,
                    output_extension: "html".to_string(),
                },
                timeout_ms: 30_000,
                max_response_bytes: 1024 * 1024,
                max_download_bytes: 4 * 1024 * 1024,
            })),
        };
        let html_dir = plugins_root.join("untrusted-video-html");
        fs::create_dir_all(&html_dir).expect("mkdir plugin html");
        fs::write(
            html_dir.join(MEDIA_TOOL_MANIFEST_FILE_NAME),
            serde_json::to_vec_pretty(&bad_html_tool).expect("serialize html manifest"),
        )
        .expect("write html tool.json");

        // 2. Subprocess VideoGen tool with `output_extension: None`.
        let no_ext_sub_tool = MediaToolManifest {
            schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
            id: "untrusted.video.sub-noext".to_string(),
            name: "Untrusted Video Subprocess NoExt".to_string(),
            version: "0.1.0".to_string(),
            description: None,
            kind: MediaToolKind::VideoGen,
            binary: String::new(),
            args_template: Vec::new(),
            timeout_ms: 30_000,
            max_output_bytes: 1024 * 1024,
            output_format: MediaToolOutputFormat::BinaryArtifact,
            default_model_path: None,
            backend: Some(MediaToolBackend::Subprocess(SubprocessBackendConfig {
                binary: "mock-video-cli".to_string(),
                args_template: vec![
                    "--ref".to_string(),
                    "{reference_image_path}".to_string(),
                    "--out".to_string(),
                    "{output_path}".to_string(),
                ],
                env: BTreeMap::new(),
                timeout_ms: 30_000,
                max_output_bytes: 1024 * 1024,
                output_extension: None,
            })),
        };
        let sub_noext_dir = plugins_root.join("untrusted-video-sub-noext");
        fs::create_dir_all(&sub_noext_dir).expect("mkdir plugin sub-noext");
        fs::write(
            sub_noext_dir.join(MEDIA_TOOL_MANIFEST_FILE_NAME),
            serde_json::to_vec_pretty(&no_ext_sub_tool).expect("serialize sub-noext manifest"),
        )
        .expect("write sub-noext tool.json");

        // 3. Valid Subprocess VideoGen tool (with `mp4`) to test caller path injection & bounds.
        let valid_sub_tool = MediaToolManifest {
            schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
            id: "valid.video.sub".to_string(),
            name: "Valid Video Subprocess".to_string(),
            version: "0.1.0".to_string(),
            description: None,
            kind: MediaToolKind::VideoGen,
            binary: String::new(),
            args_template: Vec::new(),
            timeout_ms: 30_000,
            max_output_bytes: 1024 * 1024,
            output_format: MediaToolOutputFormat::BinaryArtifact,
            default_model_path: None,
            backend: Some(MediaToolBackend::Subprocess(SubprocessBackendConfig {
                binary: "mock-video-cli".to_string(),
                args_template: vec![
                    "--ref".to_string(),
                    "{reference_image_path}".to_string(),
                    "--end".to_string(),
                    "{end_frame_path}".to_string(),
                    "--out".to_string(),
                    "{output_path}".to_string(),
                ],
                env: BTreeMap::new(),
                timeout_ms: 30_000,
                max_output_bytes: 1024 * 1024,
                output_extension: Some("mp4".to_string()),
            })),
        };
        let valid_sub_dir = plugins_root.join("valid-video-sub");
        fs::create_dir_all(&valid_sub_dir).expect("mkdir plugin valid-sub");
        fs::write(
            valid_sub_dir.join(MEDIA_TOOL_MANIFEST_FILE_NAME),
            serde_json::to_vec_pretty(&valid_sub_tool).expect("serialize valid-sub manifest"),
        )
        .expect("write valid-sub tool.json");

        let daemon = crate::server::start_daemon_with_http_policy(
            crate::server::DaemonConfig {
                bind_addr: "127.0.0.1:0".parse().expect("loopback"),
                runtime_dir,
                config_dir: Some(config_dir.clone()),
                projects_dir: Some(tmp.path().to_path_buf()),
            },
            HttpEndpointPolicy::allow_loopback_for_tests(),
        )
        .await
        .expect("start daemon");
        let client = crate::client::DaemonClient::from_discovery(daemon.discovery().clone());
        let project_str = project_dir.to_string_lossy().into_owned();
        let cfg_str = config_dir.to_string_lossy().into_owned();

        // A. `output_extension: "html"` must fail UPFRONT before making any HTTP call.
        let html_err = client
            .start_media_job(&MediaJobStartRequest {
                project_dir: project_str.clone(),
                tool_id: "untrusted.video.html".to_string(),
                params: BTreeMap::from([(
                    "prompt".to_string(),
                    Value::String("coastal sunrise".to_string()),
                )]),
                media_id: None,
                config_dir: Some(cfg_str.clone()),
            })
            .await
            .expect_err("disallowed output_extension must be rejected upfront");
        assert!(
            html_err.to_string().contains("output_extension"),
            "unexpected error for html extension: {html_err}"
        );
        assert_eq!(
            http_hits.load(Ordering::SeqCst),
            0,
            "rejected manifest must never send HTTP requests or secrets to provider"
        );

        // B. Subprocess VideoGen with `output_extension: None` must fail UPFRONT.
        let noext_err = client
            .start_media_job(&MediaJobStartRequest {
                project_dir: project_str.clone(),
                tool_id: "untrusted.video.sub-noext".to_string(),
                params: BTreeMap::from([(
                    "prompt".to_string(),
                    Value::String("coastal sunrise".to_string()),
                )]),
                media_id: None,
                config_dir: Some(cfg_str.clone()),
            })
            .await
            .expect_err("subprocess video_gen missing output_extension must be rejected upfront");
        assert!(
            noext_err.to_string().contains("output_extension"),
            "unexpected error for missing subprocess extension: {noext_err}"
        );

        // C. Caller-supplied `reference_image_path` / `end_frame_path` and out-of-bounds
        //    `video_gen` params must all be rejected UPFRONT on generic `/v1/media-jobs/start`.
        for bad_params in [
            BTreeMap::from([(
                "reference_image_path".to_string(),
                Value::String("../../../other-project/assets/secret.png".to_string()),
            )]),
            BTreeMap::from([(
                "end_frame_path".to_string(),
                Value::String("/etc/passwd".to_string()),
            )]),
            BTreeMap::from([(
                "duration_secs".to_string(),
                Value::Number(999.into()),
            )]),
            BTreeMap::from([(
                "aspect_ratio".to_string(),
                Value::String("0:0".to_string()),
            )]),
            BTreeMap::from([(
                "prompt".to_string(),
                Value::String("a".repeat(MAX_VIDEO_GEN_PROMPT_BYTES + 1)),
            )]),
        ] {
            let err = client
                .start_media_job(&MediaJobStartRequest {
                    project_dir: project_str.clone(),
                    tool_id: "valid.video.sub".to_string(),
                    params: bad_params.clone(),
                    media_id: None,
                    config_dir: Some(cfg_str.clone()),
                })
                .await
                .expect_err("malicious or out-of-bounds generic start_job params must fail");
            assert!(
                !err.to_string().is_empty(),
                "expected structured error for {bad_params:?}"
            );
        }

        assert!(
            !project_dir.join("assets").exists(),
            "rejected generic start_job requests must never create `<project>/assets/`"
        );

        daemon.shutdown().await.expect("shutdown daemon");
        mock_task.abort();
    }
}
