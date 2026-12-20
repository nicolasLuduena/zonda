use std::collections::BTreeMap;
use std::env;
use std::ffi::OsString;
use std::fmt;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::{Duration, Instant};

use http::header::{CONTENT_TYPE, HOST, HeaderName, HeaderValue};
use http::{Method, Request};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use rustls::pki_types::ServerName;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::net::TcpStream;
use tokio::process::Command;
use tokio::sync::{Notify, Semaphore, broadcast};
use tokio::task::JoinHandle;
use zonda_doc::{
    DocError, INTERNALS_DIR_NAME, MediaStorage, SmartMedia, resolve_smart_media_path,
    validate_identifier, validate_json_depth, validate_no_traversal,
    verify_existing_child_within_root,
};
use zonda_media::{ImportOptions, smart_media_import};
use zonda_plugin::{
    HttpAsyncBackendConfig, HttpEndpointPolicy, HttpMethod, MEDIA_PROVENANCE_EXT_NAMESPACE,
    MEDIA_PROVENANCE_SCHEMA_VERSION, MediaProvenanceEntry, MediaProvenanceExt, MediaToolBackend,
    MediaToolBackendKind, MediaToolKind, MediaToolManifest, SubprocessBackendConfig,
    is_forbidden_endpoint_ip, read_media_provenance_ext, validate_http_endpoint_url,
};
use zonda_proto::{Command as ProtoCommand, Transaction};

use crate::error::DaemonError;
use crate::protocol::{
    MediaJobCancelResponse, MediaJobListResponse, MediaJobResponse, MediaJobStartRequest,
    WsServerMessage,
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
const MAX_STDERR_CAPTURE_BYTES: usize = 16 * 1024;
const STDOUT_READ_CHUNK_BYTES: usize = 8 * 1024;
const MAX_JSON_RESPONSE_DEPTH: usize = 64;
const CACHE_DIR_NAME: &str = "cache";
const MEDIA_JOBS_CACHE_DIR_NAME: &str = "media_jobs";
const MAX_TLS_HTTP_HEADERS_BYTES: usize = 64 * 1024;

static TEMP_ARTIFACT_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Typed identifier for a tracked asynchronous Media Job managed by `zondad` (ADR-0005).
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

/// Lifecycle state of a tracked asynchronous Media Job (ADR-0005).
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
    cancel_flag: Arc<AtomicBool>,
    cancel_notify: Arc<Notify>,
    task_handle: Option<JoinHandle<()>>,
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

/// Manages asynchronous, tracked Media Tool jobs (`Subprocess` and `HttpAsync`) for `zondad`,
/// streaming progress and terminal events over WebSocket and committing imported Smart Media
/// plus sanitized provenance atomically through `zonda-engine` (ADR-0005).
pub struct MediaJobManager {
    store: Arc<StdMutex<MediaJobStore>>,
    worker_permits: Arc<Semaphore>,
    next_job_id: AtomicU64,
    ws_sequence: Arc<AtomicU64>,
}

impl Default for MediaJobManager {
    fn default() -> Self {
        Self::new()
    }
}

impl MediaJobManager {
    pub fn new() -> Self {
        Self {
            store: Arc::new(StdMutex::new(MediaJobStore::default())),
            worker_permits: Arc::new(Semaphore::new(MAX_ACTIVE_MEDIA_JOBS)),
            next_job_id: AtomicU64::new(1),
            ws_sequence: Arc::new(AtomicU64::new(1)),
        }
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
        let http_policy = state.http_policy;
        tool.validate_with_policy(http_policy)?;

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
            tool_id: tool.id.clone(),
            tool_kind: tool.kind,
            backend_kind: tool.backend_kind(),
            state: MediaJobState::Queued,
            created_at: now.clone(),
            updated_at: now,
        };

        let cancel_flag = Arc::new(AtomicBool::new(false));
        let cancel_notify = Arc::new(Notify::new());
        let params = req.params.clone();

        let store_bg = Arc::clone(&self.store);
        let ws_seq_bg = Arc::clone(&self.ws_sequence);
        let ws_tx_bg = state.ws_tx.clone();
        let ws_tx_initial = state.ws_tx.clone();
        let dir_bg = canonical_dir.clone();
        let job_id_bg = job_id;
        let cancel_flag_bg = Arc::clone(&cancel_flag);
        let cancel_notify_bg = Arc::clone(&cancel_notify);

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
                    cancel_flag: cancel_flag_bg,
                    cancel_notify: cancel_notify_bg,
                };
                run_media_job_worker(ctx, tool, params, input_media_path).await;
            });

            store.insert_job(
                canonical_dir,
                TrackedMediaJobEntry {
                    record: record.clone(),
                    cancel_flag,
                    cancel_notify,
                    task_handle: Some(handle),
                },
            );
            emit_media_job_ws(&ws_tx_initial, &self.ws_sequence, &record);
        }

        Ok(MediaJobResponse {
            project_dir: project_dir_str,
            job: record,
        })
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
                entry.cancel_notify.notify_waiters();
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

    /// Cancels all active Media Jobs during graceful daemon shutdown.
    pub fn cancel_all(&self) {
        let mut store = lock_store(&self.store);
        let now = now_rfc3339();
        for entry in store.by_project.values_mut().flatten() {
            if entry.record.state.is_terminal() {
                continue;
            }
            entry.cancel_flag.store(true, Ordering::Release);
            entry.cancel_notify.notify_waiters();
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
    cancel_flag: Arc<AtomicBool>,
    cancel_notify: Arc<Notify>,
}

impl MediaJobRunContext {
    fn is_cancelled(&self) -> bool {
        self.cancel_flag.load(Ordering::Acquire)
    }

    fn set_running(&self, progress: f32) {
        let clamped = if progress.is_finite() {
            progress.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let mut store = lock_store(&self.store);
        let Some(entry) = store.find_mut(&self.canonical_dir, self.job_id.as_str()) else {
            return;
        };
        if entry.record.state.is_terminal() {
            return;
        }
        if let MediaJobState::Running { progress: prev } = entry.record.state
            && clamped < prev
        {
            return;
        }
        entry.record.state = MediaJobState::Running { progress: clamped };
        entry.record.updated_at = now_rfc3339();
        emit_media_job_ws(&self.ws_tx, &self.ws_sequence, &entry.record);
    }

    fn finish_terminal(&self, state: MediaJobState) {
        let mut store = lock_store(&self.store);
        let Some(entry) = store.find_mut(&self.canonical_dir, self.job_id.as_str()) else {
            return;
        };
        if entry.record.state.is_terminal() {
            return;
        }
        entry.record.state = state;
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

async fn run_media_job_worker(
    ctx: MediaJobRunContext,
    tool: MediaToolManifest,
    params: BTreeMap<String, Value>,
    input_media_path: Option<PathBuf>,
) {
    if ctx.is_cancelled() {
        ctx.finish_terminal(MediaJobState::Cancelled);
        return;
    }

    let secret_store = match UserSecretStore::load_from_config_dir(&ctx.cfg_dir) {
        Ok(store) => store,
        Err(err) => {
            ctx.finish_terminal(MediaJobState::Failed {
                reason: err.to_string(),
            });
            return;
        }
    };
    let mut redactions = secret_store.all_secret_values_for_redaction();

    ctx.set_running(0.0);

    let backend = tool.effective_backend();
    let backend_kind = backend.kind();
    let exec_result = match backend {
        MediaToolBackend::Subprocess(cfg) => {
            execute_subprocess_job(
                &ctx,
                &tool.id,
                &cfg,
                &params,
                input_media_path.as_deref(),
                &secret_store,
                &mut redactions,
            )
            .await
        }
        MediaToolBackend::HttpAsync(cfg) => {
            execute_http_async_job(&ctx, &cfg, &params, &secret_store, &mut redactions).await
        }
    };

    let artifact_guard = match exec_result {
        Ok(ExecutionOutcome::Artifact(guard)) => guard,
        Ok(ExecutionOutcome::Cancelled) => {
            ctx.finish_terminal(MediaJobState::Cancelled);
            return;
        }
        Err(err) => {
            if ctx.is_cancelled() {
                ctx.finish_terminal(MediaJobState::Cancelled);
            } else {
                let sanitized = redact_secrets_in_text(&err.to_string(), &redactions);
                ctx.finish_terminal(MediaJobState::Failed { reason: sanitized });
            }
            return;
        }
    };

    if ctx.is_cancelled() {
        drop(artifact_guard);
        ctx.finish_terminal(MediaJobState::Cancelled);
        return;
    }

    match import_and_commit_generated_artifact(
        &ctx,
        &tool,
        backend_kind,
        &params,
        &redactions,
        artifact_guard.path(),
    )
    .await
    {
        Ok((asset_id, relative_path)) => {
            drop(artifact_guard);
            ctx.finish_terminal(MediaJobState::Succeeded {
                asset_id,
                relative_path,
            });
        }
        Err(err) => {
            drop(artifact_guard);
            let sanitized = redact_secrets_in_text(&err.to_string(), &redactions);
            ctx.finish_terminal(MediaJobState::Failed { reason: sanitized });
        }
    }
}

async fn execute_subprocess_job(
    ctx: &MediaJobRunContext,
    tool_id: &str,
    cfg: &SubprocessBackendConfig,
    params: &BTreeMap<String, Value>,
    input_media_path: Option<&Path>,
    secret_store: &UserSecretStore,
    redactions: &mut Vec<String>,
) -> Result<ExecutionOutcome, DaemonError> {
    let ext = cfg.output_extension.as_deref().unwrap_or("bin");
    let artifact_guard = allocate_temp_artifact_path(&ctx.canonical_dir, ext)?;
    let uses_output_file = cfg
        .args_template
        .iter()
        .any(|a| a.contains("{output_path}") || a.contains("{output_prefix}"));

    let argv = render_general_subprocess_argv(
        &cfg.args_template,
        params,
        input_media_path,
        artifact_guard.path(),
    )?;

    let mut resolved_env: Vec<(String, String)> = Vec::with_capacity(cfg.env.len());
    let mut env_lookup = |name: &str| env::var(name).ok();
    for (k, raw_val) in &cfg.env {
        let (resolved, secrets) =
            secret_store.resolve_template_tracking(raw_val, &mut env_lookup)?;
        redactions.extend(secrets);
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
    let stderr_pipe = child.stderr.take().ok_or_else(|| DaemonError::Transport {
        reason: format!("media tool `{tool_id}` stderr pipe unavailable"),
    })?;

    let store_progress = Arc::clone(&ctx.store);
    let ws_tx_progress = ctx.ws_tx.clone();
    let ws_seq_progress = Arc::clone(&ctx.ws_sequence);
    let dir_progress = ctx.canonical_dir.clone();
    let job_id_progress = ctx.job_id.clone();

    let stderr_task = tokio::spawn(async move {
        let mut reader = BufReader::new(stderr_pipe);
        let mut line = String::new();
        let mut captured = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line).await {
                Ok(0) => break,
                Ok(_) => {
                    let trimmed = line.trim();
                    if let Some(rest) = trimmed.strip_prefix("ZONDA_PROGRESS:")
                        && let Ok(val) = rest.trim().parse::<f32>()
                        && val.is_finite()
                    {
                        let clamped = val.clamp(0.0, 1.0);
                        let mut store = lock_store(&store_progress);
                        if let Some(entry) = store.find_mut(&dir_progress, job_id_progress.as_str())
                            && !entry.record.state.is_terminal()
                        {
                            let should_update = match entry.record.state {
                                MediaJobState::Running { progress: prev } => clamped >= prev,
                                MediaJobState::Queued => true,
                                _ => false,
                            };
                            if should_update {
                                entry.record.state = MediaJobState::Running { progress: clamped };
                                entry.record.updated_at = now_rfc3339();
                                emit_media_job_ws(&ws_tx_progress, &ws_seq_progress, &entry.record);
                            }
                        }
                    } else if captured.len() < MAX_STDERR_CAPTURE_BYTES {
                        let remaining = MAX_STDERR_CAPTURE_BYTES.saturating_sub(captured.len());
                        let take_len = line.len().min(remaining);
                        if let Some(slice) = line.get(..take_len) {
                            captured.push_str(slice);
                        }
                    }
                }
                Err(_) => break,
            }
        }
        captured.trim().to_string()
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

    let wait_outcome = tokio::select! {
        biased;
        () = ctx.cancel_notify.notified() => {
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

    Ok(ExecutionOutcome::Artifact(artifact_guard))
}

async fn execute_http_async_job(
    ctx: &MediaJobRunContext,
    cfg: &HttpAsyncBackendConfig,
    params: &BTreeMap<String, Value>,
    secret_store: &UserSecretStore,
    redactions: &mut Vec<String>,
) -> Result<ExecutionOutcome, DaemonError> {
    let deadline = Instant::now() + Duration::from_millis(cfg.timeout_ms);
    let http_policy = ctx.state.http_policy;

    let submit_headers = resolve_headers(&cfg.submit.headers, secret_store, redactions)?;
    let submit_body = render_body_template(&cfg.submit.body_template, params, secret_store, redactions)?;
    let submit_body_bytes = match cfg.submit.method {
        HttpMethod::Get => None,
        HttpMethod::Post | HttpMethod::Put => Some(
            serde_json::to_vec(&submit_body)
                .map_err(|source| DaemonError::MalformedJson { source })?,
        ),
    };

    if ctx.is_cancelled() {
        return Ok(ExecutionOutcome::Cancelled);
    }

    let submit_bytes = match send_bounded_http_request(
        &cfg.submit.url,
        cfg.submit.method,
        &submit_headers,
        submit_body_bytes,
        remaining_until(deadline)?,
        cfg.max_response_bytes,
        http_policy,
        &ctx.cancel_flag,
        &ctx.cancel_notify,
    )
    .await?
    {
        HttpTransferOutcome::Body(bytes) => bytes,
        HttpTransferOutcome::Cancelled => return Ok(ExecutionOutcome::Cancelled),
    };

    let submit_json = parse_bounded_json(&submit_bytes)?;

    let final_json = if let Some(poll_spec) = &cfg.poll {
        let job_id_path = cfg.submit.job_id_path.as_deref().ok_or(
            DaemonError::InvalidMediaToolRequest {
                reason: "HttpAsync poll spec requires submit.job_id_path",
            },
        )?;
        let remote_job_id = extract_json_string(&submit_json, job_id_path).ok_or(
            DaemonError::InvalidMediaToolRequest {
                reason: "submit response missing string job_id at submit.job_id_path",
            },
        )?;
        validate_remote_job_id(&remote_job_id)?;

        let poll_url = poll_spec.url_template.replace("{job_id}", &remote_job_id);
        validate_http_endpoint_url(&poll_url, http_policy)?;
        let poll_headers = resolve_headers(&poll_spec.headers, secret_store, redactions)?;

        let mut settled_json: Option<Value> = None;
        for attempt in 1..=poll_spec.max_attempts {
            if ctx.is_cancelled() {
                return Ok(ExecutionOutcome::Cancelled);
            }
            let poll_bytes = match send_bounded_http_request(
                &poll_url,
                poll_spec.method,
                &poll_headers,
                None,
                remaining_until(deadline)?,
                cfg.max_response_bytes,
                http_policy,
                &ctx.cancel_flag,
                &ctx.cancel_notify,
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
                ctx.set_running(normalized);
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
            tokio::select! {
                biased;
                () = ctx.cancel_notify.notified() => {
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

    if ctx.is_cancelled() {
        return Ok(ExecutionOutcome::Cancelled);
    }

    let artifact_bytes = if let Some(url_path) = &cfg.result.result_url_path
        && let Some(result_url) = extract_json_string(&final_json, url_path)
    {
        validate_http_endpoint_url(&result_url, http_policy)?;
        match send_bounded_http_request(
            &result_url,
            HttpMethod::Get,
            &[],
            None,
            remaining_until(deadline)?,
            cfg.max_download_bytes,
            http_policy,
            &ctx.cancel_flag,
            &ctx.cancel_notify,
        )
        .await?
        {
            HttpTransferOutcome::Body(bytes) => bytes,
            HttpTransferOutcome::Cancelled => return Ok(ExecutionOutcome::Cancelled),
        }
    } else if let Some(b64_path) = &cfg.result.result_base64_path
        && let Some(raw_b64) = extract_json_string(&final_json, b64_path)
    {
        decode_base64_bounded(&raw_b64, cfg.max_download_bytes)?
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

    let artifact_guard = allocate_temp_artifact_path(&ctx.canonical_dir, &cfg.result.output_extension)?;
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

async fn import_and_commit_generated_artifact(
    ctx: &MediaJobRunContext,
    tool: &MediaToolManifest,
    backend_kind: MediaToolBackendKind,
    params: &BTreeMap<String, Value>,
    redactions: &[String],
    temp_artifact_path: &Path,
) -> Result<(String, String), DaemonError> {
    let raw_dir = ctx.canonical_dir.to_string_lossy();
    let (canonical_dir, session_lock) = ctx.state.get_or_open_session(&raw_dir).await?;
    let mut session = session_lock.lock().await;
    ctx.state
        .reload_session_and_notify(&canonical_dir, &mut session)?;

    let asset_id = allocate_unique_generated_asset_id(&tool.id, &session.engine.project().media);
    let ext = temp_artifact_path
        .extension()
        .and_then(|e| e.to_str())
        .filter(|e| !e.is_empty() && e.bytes().all(|b| b.is_ascii_alphanumeric()))
        .unwrap_or("bin");
    let asset_file_name = format!("{asset_id}.{ext}");

    let existing_assets_before = snapshot_existing_asset_files(&canonical_dir);
    let dir_for_import = canonical_dir.clone();
    let src_for_import = temp_artifact_path.to_path_buf();
    let id_for_import = asset_id.clone();
    let file_name_for_import = asset_file_name.clone();

    let imported: SmartMedia = tokio::task::spawn_blocking(move || {
        smart_media_import(
            &dir_for_import,
            &src_for_import,
            &id_for_import,
            ImportOptions {
                asset_file_name: Some(file_name_for_import),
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

    let mut provenance = read_media_provenance_ext(session.engine.project())
        .ok()
        .flatten()
        .unwrap_or(MediaProvenanceExt {
            schema_version: MEDIA_PROVENANCE_SCHEMA_VERSION,
            entries: BTreeMap::new(),
        });

    let sanitized_params = sanitize_provenance_params(params, redactions);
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
    let prov_value =
        serde_json::to_value(&provenance).map_err(|source| DaemonError::MalformedJson { source })?;

    let tx = match Transaction::new(
        format!("Generate Smart Media `{}` via `{}`", imported.id, tool.id),
        vec![
            ProtoCommand::AddSmartMedia {
                media: imported.clone(),
            },
            ProtoCommand::SetProjectExt {
                namespace: MEDIA_PROVENANCE_EXT_NAMESPACE.to_string(),
                value: Some(prov_value),
            },
        ],
    ) {
        Ok(tx) => tx,
        Err(err) => {
            if let Some(created) = newly_created_asset.as_deref() {
                rollback_imported_asset_file(&canonical_dir, created);
            }
            return Err(DaemonError::Proto(err));
        }
    };

    if let Err(err) =
        commit_with_turn_context(&ctx.state, &canonical_dir, &mut session, tx, None).await
    {
        if let Some(created) = newly_created_asset.as_deref() {
            rollback_imported_asset_file(&canonical_dir, created);
        }
        return Err(err);
    }

    Ok((imported.id, imported.asset_path))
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
        if is_sensitive_param_key(k) {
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
                if !is_sensitive_param_key(k) {
                    next.insert(k.clone(), sanitize_json_value(v, redactions, depth + 1));
                }
            }
            Value::Object(next)
        }
    }
}

fn is_sensitive_param_key(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("secret")
        || lower.contains("token")
        || lower.contains("api_key")
        || lower.contains("api-key")
        || lower.contains("apikey")
        || lower.contains("password")
        || lower.contains("passwd")
        || lower.contains("auth")
        || lower.contains("credential")
        || lower.contains("cookie")
        || lower.ends_with("_key")
        || lower.ends_with("-key")
}

fn render_general_subprocess_argv(
    template: &[String],
    params: &BTreeMap<String, Value>,
    input_media_path: Option<&Path>,
    output_path: &Path,
) -> Result<Vec<OsString>, DaemonError> {
    validate_no_traversal(output_path)?;
    if let Some(inp) = input_media_path {
        validate_no_traversal(inp)?;
    }

    let output_prefix = output_path.with_extension("");
    let mut rendered = Vec::with_capacity(template.len());
    for entry in template {
        if entry == "{output_path}" {
            rendered.push(output_path.as_os_str().to_os_string());
            continue;
        }
        if entry == "{output_prefix}" {
            rendered.push(output_prefix.as_os_str().to_os_string());
            continue;
        }
        if entry == "{input_path}" || entry == "{media_path}" {
            let inp = input_media_path.ok_or(DaemonError::InvalidMediaToolRequest {
                reason: "tool args_template requires {input_path} but no media_id was provided",
            })?;
            rendered.push(inp.as_os_str().to_os_string());
            continue;
        }

        let mut arg = OsString::new();
        let mut rest = entry.as_str();
        while let Some(open_idx) = rest.find('{') {
            if let Some(prefix) = rest.get(..open_idx) {
                arg.push(prefix);
            }
            let after_open = rest.get(open_idx + 1..).unwrap_or("");
            let Some(close_rel) = after_open.find('}') else {
                return Err(DaemonError::InvalidMediaToolRequest {
                    reason: "unclosed placeholder in args_template",
                });
            };
            let key = after_open.get(..close_rel).unwrap_or("");
            match key {
                "output_path" => arg.push(output_path.as_os_str()),
                "output_prefix" => arg.push(output_prefix.as_os_str()),
                "input_path" | "media_path" => {
                    let inp = input_media_path.ok_or(DaemonError::InvalidMediaToolRequest {
                        reason: "tool args_template requires {input_path} but no media_id was provided",
                    })?;
                    arg.push(inp.as_os_str());
                }
                other => {
                    if let Some(val) = params.get(other) {
                        let formatted = json_scalar_to_string(val)?;
                        if formatted.contains('\0') {
                            return Err(DaemonError::InvalidMediaToolRequest {
                                reason: "parameter value cannot contain NUL bytes",
                            });
                        }
                        arg.push(formatted);
                    }
                }
            }
            rest = after_open.get(close_rel + 1..).unwrap_or("");
        }
        arg.push(rest);
        rendered.push(arg);
    }
    Ok(rendered)
}

fn json_scalar_to_string(val: &Value) -> Result<String, DaemonError> {
    match val {
        Value::String(s) => Ok(s.clone()),
        Value::Number(n) => Ok(n.to_string()),
        Value::Bool(b) => Ok(b.to_string()),
        Value::Null => Ok(String::new()),
        Value::Array(_) | Value::Object(_) => {
            serde_json::to_string(val).map_err(|source| DaemonError::MalformedJson { source })
        }
    }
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
        redactions.extend(secrets);
        out.push((k.clone(), resolved));
    }
    Ok(out)
}

fn render_body_template(
    template: &Value,
    params: &BTreeMap<String, Value>,
    secret_store: &UserSecretStore,
    redactions: &mut Vec<String>,
) -> Result<Value, DaemonError> {
    render_body_template_inner(template, params, secret_store, redactions, 0)
}

fn render_body_template_inner(
    template: &Value,
    params: &BTreeMap<String, Value>,
    secret_store: &UserSecretStore,
    redactions: &mut Vec<String>,
    depth: usize,
) -> Result<Value, DaemonError> {
    if depth > 32 {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "body_template nesting depth exceeded",
        });
    }
    match template {
        Value::Null | Value::Bool(_) | Value::Number(_) => Ok(template.clone()),
        Value::String(s) => {
            let mut env_lookup = |name: &str| env::var(name).ok();
            let (after_secrets, secrets) =
                secret_store.resolve_template_tracking(s, &mut env_lookup)?;
            redactions.extend(secrets);

            if let Some(param_name) = after_secrets
                .strip_prefix('{')
                .and_then(|r| r.strip_suffix('}'))
                && !param_name.contains('{')
                && !param_name.contains('}')
                && let Some(val) = params.get(param_name)
            {
                return Ok(val.clone());
            }

            let mut out = String::with_capacity(after_secrets.len());
            let mut rest = after_secrets.as_str();
            while let Some(open) = rest.find('{') {
                if let Some(prefix) = rest.get(..open) {
                    out.push_str(prefix);
                }
                let after = rest.get(open + 1..).unwrap_or("");
                if let Some(close) = after.find('}') {
                    let key = after.get(..close).unwrap_or("");
                    if let Some(val) = params.get(key) {
                        out.push_str(&json_scalar_to_string(val)?);
                    }
                    rest = after.get(close + 1..).unwrap_or("");
                } else {
                    out.push('{');
                    rest = after;
                }
            }
            out.push_str(rest);
            Ok(Value::String(out))
        }
        Value::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(render_body_template_inner(
                    item,
                    params,
                    secret_store,
                    redactions,
                    depth + 1,
                )?);
            }
            Ok(Value::Array(out))
        }
        Value::Object(map) => {
            let mut out = serde_json::Map::with_capacity(map.len());
            for (k, v) in map {
                out.insert(
                    k.clone(),
                    render_body_template_inner(v, params, secret_store, redactions, depth + 1)?,
                );
            }
            Ok(Value::Object(out))
        }
    }
}

enum HttpTransferOutcome {
    Body(Vec<u8>),
    Cancelled,
}

struct ParsedEndpointUrl {
    is_https: bool,
    host: String,
    port: u16,
    host_header: String,
    path_and_query: String,
}

fn parse_endpoint_url(url: &str, policy: HttpEndpointPolicy) -> Result<ParsedEndpointUrl, DaemonError> {
    validate_http_endpoint_url(url, policy)?;
    let (scheme, after_scheme) = url.split_once("://").ok_or(DaemonError::InvalidMediaToolRequest {
        reason: "URL missing scheme",
    })?;
    let is_https = scheme.eq_ignore_ascii_case("https");
    let authority_end = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    let authority = after_scheme.get(..authority_end).unwrap_or("");
    let raw_tail = after_scheme.get(authority_end..).unwrap_or("");
    let tail_no_frag = raw_tail.split('#').next().unwrap_or("");
    let path_and_query = if tail_no_frag.is_empty() {
        "/".to_string()
    } else if tail_no_frag.starts_with('?') {
        format!("/{tail_no_frag}")
    } else {
        tail_no_frag.to_string()
    };

    let (host, explicit_port) = if let Some(after_open) = authority.strip_prefix('[') {
        let close = after_open
            .find(']')
            .ok_or(DaemonError::InvalidMediaToolRequest {
                reason: "malformed IPv6 URL host",
            })?;
        let h = after_open.get(..close).unwrap_or("");
        let rest = after_open.get(close + 1..).unwrap_or("");
        let p = rest
            .strip_prefix(':')
            .map(|s| s.parse::<u16>())
            .transpose()
            .map_err(|_| DaemonError::InvalidMediaToolRequest {
                reason: "invalid URL port",
            })?;
        (h.to_string(), p)
    } else if let Some((h, p_str)) = authority.rsplit_once(':') {
        let p = p_str
            .parse::<u16>()
            .map_err(|_| DaemonError::InvalidMediaToolRequest {
                reason: "invalid URL port",
            })?;
        (h.to_string(), Some(p))
    } else {
        (authority.to_string(), None)
    };

    let default_port = if is_https { 443 } else { 80 };
    let port = explicit_port.unwrap_or(default_port);
    let host_header = if host.contains(':') {
        if port == default_port {
            format!("[{host}]")
        } else {
            format!("[{host}]:{port}")
        }
    } else if port == default_port {
        host.clone()
    } else {
        format!("{host}:{port}")
    };

    Ok(ParsedEndpointUrl {
        is_https,
        host,
        port,
        host_header,
        path_and_query,
    })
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
    method: HttpMethod,
    headers: &[(String, String)],
    body: Option<Vec<u8>>,
    timeout: Duration,
    max_response_bytes: usize,
    policy: HttpEndpointPolicy,
    cancel_flag: &AtomicBool,
    cancel_notify: &Notify,
) -> Result<HttpTransferOutcome, DaemonError> {
    if cancel_flag.load(Ordering::Acquire) {
        return Ok(HttpTransferOutcome::Cancelled);
    }
    let parsed = parse_endpoint_url(url, policy)?;
    let validated_addr = resolve_validated_socket_addr(&parsed.host, parsed.port, policy).await?;

    let transfer_fut = async move {
        if parsed.is_https {
            send_https_rustls_blocking(
                validated_addr,
                parsed,
                method,
                headers.to_vec(),
                body,
                timeout,
                max_response_bytes,
            )
            .await
        } else {
            send_http_hyper(
                validated_addr,
                &parsed,
                method,
                headers,
                body,
                max_response_bytes,
            )
            .await
        }
    };

    tokio::select! {
        biased;
        () = cancel_notify.notified() => Ok(HttpTransferOutcome::Cancelled),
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

async fn send_http_hyper(
    addr: SocketAddr,
    parsed: &ParsedEndpointUrl,
    method: HttpMethod,
    headers: &[(String, String)],
    body: Option<Vec<u8>>,
    max_response_bytes: usize,
) -> Result<Vec<u8>, DaemonError> {
    let stream = TcpStream::connect(addr)
        .await
        .map_err(|err| DaemonError::Transport {
            reason: format!("HTTP connect failed: {err}"),
        })?;
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|err| DaemonError::Transport {
            reason: format!("HTTP handshake failed: {err}"),
        })?;
    tokio::spawn(async move {
        let _ = conn.await;
    });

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

async fn send_https_rustls_blocking(
    addr: SocketAddr,
    parsed: ParsedEndpointUrl,
    method: HttpMethod,
    headers: Vec<(String, String)>,
    body: Option<Vec<u8>>,
    timeout: Duration,
    max_response_bytes: usize,
) -> Result<Vec<u8>, DaemonError> {
    let tls_cfg = shared_tls_client_config()?;
    tokio::task::spawn_blocking(move || {
        let tcp = std::net::TcpStream::connect_timeout(&addr, timeout).map_err(|err| {
            DaemonError::Transport {
                reason: format!("HTTPS connect failed: {err}"),
            }
        })?;
        let _ = tcp.set_read_timeout(Some(timeout));
        let _ = tcp.set_write_timeout(Some(timeout));

        let server_name = ServerName::try_from(parsed.host.clone()).map_err(|_| {
            DaemonError::InvalidMediaToolRequest {
                reason: "invalid TLS server name",
            }
        })?;
        let conn = rustls::ClientConnection::new(tls_cfg, server_name).map_err(|err| {
            DaemonError::Transport {
                reason: format!("TLS client init failed: {err}"),
            }
        })?;
        let mut tls_stream = rustls::StreamOwned::new(conn, tcp);

        let method_str = match method {
            HttpMethod::Get => "GET",
            HttpMethod::Post => "POST",
            HttpMethod::Put => "PUT",
        };
        let body_bytes = body.unwrap_or_default();
        let mut wire = format!(
            "{method_str} {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n",
            parsed.path_and_query, parsed.host_header
        );
        let has_ct = headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("content-type"));
        if !body_bytes.is_empty() && !has_ct {
            wire.push_str("Content-Type: application/json\r\n");
        }
        if !body_bytes.is_empty() || matches!(method, HttpMethod::Post | HttpMethod::Put) {
            wire.push_str(&format!("Content-Length: {}\r\n", body_bytes.len()));
        }
        for (k, v) in &headers {
            wire.push_str(&format!("{k}: {v}\r\n"));
        }
        wire.push_str("\r\n");

        tls_stream
            .write_all(wire.as_bytes())
            .and_then(|()| tls_stream.write_all(&body_bytes))
            .and_then(|()| tls_stream.flush())
            .map_err(|err| DaemonError::Transport {
                reason: format!("HTTPS write failed: {err}"),
            })?;

        let total_cap = max_response_bytes.saturating_add(MAX_TLS_HTTP_HEADERS_BYTES);
        let mut raw = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            let n = tls_stream.read(&mut chunk).map_err(|err| DaemonError::Transport {
                reason: format!("HTTPS read failed: {err}"),
            })?;
            if n == 0 {
                break;
            }
            if raw.len().saturating_add(n) > total_cap {
                return Err(DaemonError::PayloadTooLarge {
                    actual: raw.len().saturating_add(n),
                    max: max_response_bytes,
                });
            }
            if let Some(slice) = chunk.get(..n) {
                raw.extend_from_slice(slice);
            }
        }

        parse_raw_http1_response(&raw, max_response_bytes)
    })
    .await
    .map_err(|err| DaemonError::Transport {
        reason: format!("HTTPS blocking task failed: {err}"),
    })?
}

fn parse_raw_http1_response(raw: &[u8], max_body_bytes: usize) -> Result<Vec<u8>, DaemonError> {
    let Some(header_end) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
        return Err(DaemonError::Transport {
            reason: "malformed HTTPS response: missing header terminator".to_string(),
        });
    };
    let head = std::str::from_utf8(raw.get(..header_end).unwrap_or(&[])).map_err(|_| {
        DaemonError::Transport {
            reason: "non-UTF-8 HTTPS response headers".to_string(),
        }
    })?;
    let body_raw = raw.get(header_end + 4..).unwrap_or(&[]);

    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| DaemonError::Transport {
            reason: "malformed HTTPS status line".to_string(),
        })?;

    let is_chunked = head.lines().skip(1).any(|line| {
        if let Some((name, val)) = line.split_once(':') {
            name.trim().eq_ignore_ascii_case("transfer-encoding")
                && val.to_ascii_lowercase().contains("chunked")
        } else {
            false
        }
    });

    let body = if is_chunked {
        decode_http_chunked(body_raw, max_body_bytes)?
    } else {
        if body_raw.len() > max_body_bytes {
            return Err(DaemonError::PayloadTooLarge {
                actual: body_raw.len(),
                max: max_body_bytes,
            });
        }
        body_raw.to_vec()
    };

    if !(200..300).contains(&status) {
        let excerpt = String::from_utf8_lossy(body.get(..body.len().min(512)).unwrap_or(&[]))
            .into_owned();
        return Err(DaemonError::HttpStatus {
            status,
            message: excerpt,
        });
    }
    Ok(body)
}

fn decode_http_chunked(mut rest: &[u8], max_bytes: usize) -> Result<Vec<u8>, DaemonError> {
    let mut out = Vec::new();
    loop {
        let Some(crlf) = rest.windows(2).position(|w| w == b"\r\n") else {
            return Err(DaemonError::Transport {
                reason: "malformed chunked HTTPS body".to_string(),
            });
        };
        let size_line = std::str::from_utf8(rest.get(..crlf).unwrap_or(&[])).map_err(|_| {
            DaemonError::Transport {
                reason: "non-UTF-8 chunk size".to_string(),
            }
        })?;
        let hex_part = size_line.split(';').next().unwrap_or("").trim();
        let chunk_len = usize::from_str_radix(hex_part, 16).map_err(|_| DaemonError::Transport {
            reason: "invalid chunk size hex".to_string(),
        })?;
        rest = rest.get(crlf + 2..).unwrap_or(&[]);
        if chunk_len == 0 {
            break;
        }
        if out.len().saturating_add(chunk_len) > max_bytes {
            return Err(DaemonError::PayloadTooLarge {
                actual: out.len().saturating_add(chunk_len),
                max: max_bytes,
            });
        }
        let Some(chunk_data) = rest.get(..chunk_len) else {
            return Err(DaemonError::Transport {
                reason: "truncated chunked HTTPS body".to_string(),
            });
        };
        out.extend_from_slice(chunk_data);
        rest = rest.get(chunk_len + 2..).unwrap_or(&[]);
    }
    Ok(out)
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
        || id.contains('\0')
        || id.contains('/')
        || id.contains('\\')
        || id.contains("..")
        || id.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "provider returned unsafe remote job_id",
        });
    }
    Ok(())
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

fn allocate_temp_artifact_path(
    canonical_project_dir: &Path,
    ext: &str,
) -> Result<TempArtifactGuard, DaemonError> {
    let internals = ensure_checked_subdir(canonical_project_dir, INTERNALS_DIR_NAME)?;
    let cache_dir = ensure_checked_subdir(&internals, CACHE_DIR_NAME)?;
    let jobs_dir = ensure_checked_subdir(&cache_dir, MEDIA_JOBS_CACHE_DIR_NAME)?;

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
    let path = jobs_dir.join(format!("artifact-{pid}-{seq}-{suffix:08x}.{safe_ext}"));
    validate_no_traversal(&path)?;
    Ok(TempArtifactGuard { path })
}

fn ensure_checked_subdir(canonical_parent: &Path, child_name: &str) -> Result<PathBuf, DaemonError> {
    match verify_existing_child_within_root(canonical_parent, child_name)? {
        Some(existing) => {
            if !existing.is_dir() {
                return Err(DaemonError::Doc(DocError::NotADirectory { path: existing }));
            }
            if !existing.starts_with(canonical_parent) {
                return Err(DaemonError::Doc(DocError::PathTraversal { path: existing }));
            }
            Ok(existing)
        }
        None => {
            let dir = canonical_parent.join(child_name);
            fs::create_dir(&dir).map_err(|source| DaemonError::Io {
                path: dir.clone(),
                source,
            })?;
            let canonical = fs::canonicalize(&dir).map_err(|source| DaemonError::Io {
                path: dir,
                source,
            })?;
            if !canonical.starts_with(canonical_parent) {
                return Err(DaemonError::Doc(DocError::PathTraversal { path: canonical }));
            }
            Ok(canonical)
        }
    }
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
