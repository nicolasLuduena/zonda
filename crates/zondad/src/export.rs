use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};

use tokio::sync::{Mutex as AsyncMutex, broadcast};
use zonda_doc::{
    CompositionKind, DocError, EXPORTS_DIR_NAME, ExportFormat, Project, eval_audio_plan,
    eval_deliverable_at, eval_deliverable_pages, format_export_page_rel_path,
    resolve_project_export_path, resolve_smart_media_path, validate_identifier,
    validate_no_traversal, verify_existing_child_within_root, write_atomic,
};
use zonda_media::{
    AudioEncodeConfig, ColorRange, ColorSpace, ExportJobProgress, ExportJobState, Mp4EncodeConfig,
    TARGET_AUDIO_SAMPLE_RATE, VideoDecoderSession, mix_audio_plan, open_project_h264_mp4_encoder,
    ticks_to_sample_ceil, ticks_to_sample_floor,
};
use zonda_render::{
    DEFAULT_JPG_QUALITY, OffscreenGpu, RgbaImageBuffer, SceneRenderer, Yuv420pPlaneData,
    YuvColorRange, YuvColorSpace, encode_jpg_bytes, encode_pdf_bytes, encode_png_bytes,
    encode_webp_bytes, yuv_layer_cache_key,
};

use crate::error::DaemonError;
use crate::protocol::{
    ExportCancelResponse, ExportJobListResponse, ExportJobRecord, ExportJobResponse,
    ExportStartRequest, WsServerMessage,
};
use crate::time::now_rfc3339;

const MAX_TRACKED_JOBS_PER_PROJECT: usize = 64;
const MAX_ACTIVE_EXPORT_JOBS: usize = 8;
const MAX_OUTPUT_NAME_BYTES: usize = 256;
const MAX_CACHED_VIDEO_DECODERS: usize = 16;

struct TrackedJobEntry {
    record: ExportJobRecord,
    cancel_flag: Arc<AtomicBool>,
}

#[derive(Default)]
struct ExportStore {
    /// Per canonical project directory, ordered newest-last in insertion order (returned newest-first).
    by_project: BTreeMap<PathBuf, Vec<TrackedJobEntry>>,
}

impl ExportStore {
    fn active_job_count(&self) -> usize {
        self.by_project
            .values()
            .flat_map(|jobs| jobs.iter())
            .filter(|entry| !entry.record.progress.is_terminal())
            .count()
    }

    fn insert_job(&mut self, project_dir: PathBuf, entry: TrackedJobEntry) {
        let jobs = self.by_project.entry(project_dir).or_default();
        if jobs.len() >= MAX_TRACKED_JOBS_PER_PROJECT {
            if let Some(evict_idx) = jobs.iter().position(|e| e.record.progress.is_terminal()) {
                let _ = jobs.remove(evict_idx);
            } else if !jobs.is_empty() {
                let _ = jobs.remove(0);
            }
        }
        jobs.push(entry);
    }

    fn find_mut(&mut self, project_dir: &Path, job_id: &str) -> Option<&mut TrackedJobEntry> {
        self.by_project
            .get_mut(project_dir)?
            .iter_mut()
            .find(|entry| entry.record.job_id == job_id)
    }

    fn find(&self, project_dir: &Path, job_id: &str) -> Option<&TrackedJobEntry> {
        self.by_project
            .get(project_dir)?
            .iter()
            .find(|entry| entry.record.job_id == job_id)
    }
}

/// Manages asynchronous, tracked Export Jobs for `zondad` and streams progress/terminal updates
/// over the authenticated WebSocket broadcast channel.
pub struct ExportJobManager {
    store: Arc<StdMutex<ExportStore>>,
    next_job_id: AtomicU64,
    ws_sequence: Arc<AtomicU64>,
}

impl Default for ExportJobManager {
    fn default() -> Self {
        Self::new()
    }
}

impl ExportJobManager {
    pub fn new() -> Self {
        Self {
            store: Arc::new(StdMutex::new(ExportStore::default())),
            next_job_id: AtomicU64::new(1),
            ws_sequence: Arc::new(AtomicU64::new(1)),
        }
    }

    /// Validates an Export Job request up front (before creating any directory or file), registers
    /// a `Queued` tracked job, broadcasts the initial WebSocket event, and spawns the background
    /// render/encode worker.
    pub fn start_export(
        &self,
        canonical_dir: PathBuf,
        project: Project,
        req: &ExportStartRequest,
        offscreen_gpu: Arc<AsyncMutex<Option<OffscreenGpu>>>,
        ws_tx: broadcast::Sender<WsServerMessage>,
    ) -> Result<ExportJobResponse, DaemonError> {
        project.validate()?;
        validate_identifier(&req.deliverable_id, "deliverable_id")?;

        let deliverable = project
            .deliverables
            .get(&req.deliverable_id)
            .ok_or_else(|| {
                DaemonError::Doc(DocError::MissingReference {
                    kind: "deliverable",
                    id: req.deliverable_id.clone(),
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

        let format = req.format.unwrap_or(deliverable.format);
        let plan = match &composition.body {
            CompositionKind::Static { pages } => {
                if format == ExportFormat::Mp4 {
                    return Err(DaemonError::InvalidExportRequest {
                        reason: "MP4 export requires a timed composition",
                    });
                }
                if pages.is_empty() {
                    return Err(DaemonError::InvalidExportRequest {
                        reason: "static composition has zero pages to export",
                    });
                }
                let page_count = pages.len();
                let base_rel_out = resolve_base_output_name(
                    req.output_name.as_deref(),
                    &deliverable.id,
                    format,
                    page_count,
                )?;
                let planned_count = if format == ExportFormat::Pdf {
                    1
                } else {
                    page_count
                };
                let mut planned_rel_paths = Vec::with_capacity(planned_count);
                for idx in 0..planned_count {
                    let rel = format_export_page_rel_path(&base_rel_out, format, idx, page_count)?;
                    let _ = resolve_project_export_path(&canonical_dir, &rel)?;
                    planned_rel_paths.push(rel);
                }
                ExportExecutionPlan::Static {
                    planned_rel_paths,
                    total_pages: page_count as u64,
                }
            }
            CompositionKind::Timed { timeline } => {
                if format != ExportFormat::Mp4 {
                    return Err(DaemonError::InvalidExportRequest {
                        reason: "timed composition export requires MP4 format",
                    });
                }
                let total_frames = timeline.frame_count()?;
                let probe_cfg = Mp4EncodeConfig::new(
                    deliverable.width,
                    deliverable.height,
                    timeline.frame_rate,
                    total_frames,
                );
                probe_cfg.validate()?;

                let base_rel_out = resolve_base_output_name(
                    req.output_name.as_deref(),
                    &deliverable.id,
                    ExportFormat::Mp4,
                    1,
                )?;
                let rel_out = format_export_page_rel_path(&base_rel_out, ExportFormat::Mp4, 0, 1)?;
                let _ = resolve_project_export_path(&canonical_dir, &rel_out)?;
                ExportExecutionPlan::TimedMp4 {
                    rel_out,
                    total_frames,
                }
            }
        };

        let total_frames = match &plan {
            ExportExecutionPlan::Static { total_pages, .. } => *total_pages,
            ExportExecutionPlan::TimedMp4 { total_frames, .. } => *total_frames,
        };

        let now = now_rfc3339();
        let project_dir_str = canonical_dir.to_string_lossy().into_owned();
        let job_num = self.next_job_id.fetch_add(1, Ordering::Relaxed);
        let job_id = format!("export-{job_num}");
        let record = ExportJobRecord {
            job_id: job_id.clone(),
            project_dir: project_dir_str.clone(),
            deliverable_id: deliverable.id.clone(),
            deliverable_name: deliverable.name.clone(),
            composition_id: deliverable.composition_id.clone(),
            format,
            progress: ExportJobProgress::queued(total_frames),
            output_paths: Vec::new(),
            created_at: now.clone(),
            updated_at: now,
        };
        let cancel_flag = Arc::new(AtomicBool::new(false));

        {
            let mut store = lock_store(&self.store);
            if store.active_job_count() >= MAX_ACTIVE_EXPORT_JOBS {
                return Err(DaemonError::TooManyActiveExports {
                    limit: MAX_ACTIVE_EXPORT_JOBS,
                });
            }
            store.insert_job(
                canonical_dir.clone(),
                TrackedJobEntry {
                    record: record.clone(),
                    cancel_flag: Arc::clone(&cancel_flag),
                },
            );
        }

        emit_ws_event(&ws_tx, &self.ws_sequence, &record);

        let store_bg = Arc::clone(&self.store);
        let ws_seq_bg = Arc::clone(&self.ws_sequence);
        let job_id_bg = job_id;
        let deliv_id_bg = deliverable.id.clone();
        let comp_id_bg = deliverable.composition_id.clone();
        let output_dims = (deliverable.width, deliverable.height);

        tokio::spawn(async move {
            let gpu_guard = offscreen_gpu.lock_owned().await;
            let _ = tokio::task::spawn_blocking(move || {
                let mut gpu_slot = gpu_guard;
                run_export_worker(
                    &store_bg,
                    &ws_tx,
                    &ws_seq_bg,
                    &canonical_dir,
                    &project,
                    &job_id_bg,
                    &deliv_id_bg,
                    &comp_id_bg,
                    output_dims,
                    format,
                    plan,
                    &cancel_flag,
                    &mut gpu_slot,
                );
            })
            .await;
        });

        Ok(ExportJobResponse {
            project_dir: project_dir_str,
            job: record,
        })
    }

    /// Lists all tracked Export Jobs for `canonical_dir` in reverse chronological order (newest first).
    pub fn list_exports(&self, canonical_dir: &Path) -> ExportJobListResponse {
        let store = lock_store(&self.store);
        let mut jobs: Vec<ExportJobRecord> = store
            .by_project
            .get(canonical_dir)
            .map(|entries| entries.iter().map(|e| e.record.clone()).collect())
            .unwrap_or_default();
        jobs.reverse();
        ExportJobListResponse {
            project_dir: canonical_dir.to_string_lossy().into_owned(),
            jobs,
        }
    }

    /// Fetches a single tracked Export Job by `job_id` for `canonical_dir`.
    pub fn get_export(
        &self,
        canonical_dir: &Path,
        job_id: &str,
    ) -> Result<ExportJobResponse, DaemonError> {
        validate_job_id(job_id)?;
        let store = lock_store(&self.store);
        let entry = store
            .find(canonical_dir, job_id)
            .ok_or_else(|| DaemonError::ExportJobNotFound {
                job_id: job_id.to_string(),
            })?;
        Ok(ExportJobResponse {
            project_dir: canonical_dir.to_string_lossy().into_owned(),
            job: entry.record.clone(),
        })
    }

    /// Cancels an active (`Queued` or `Running`) Export Job, transitioning queued jobs immediately
    /// and signaling running workers to halt cleanly at the next page/frame boundary.
    pub fn cancel_export(
        &self,
        canonical_dir: &Path,
        job_id: &str,
        ws_tx: &broadcast::Sender<WsServerMessage>,
    ) -> Result<ExportCancelResponse, DaemonError> {
        validate_job_id(job_id)?;

        let (cancelled, record, emit_now) = {
            let mut store = lock_store(&self.store);
            let entry = store
                .find_mut(canonical_dir, job_id)
                .ok_or_else(|| DaemonError::ExportJobNotFound {
                    job_id: job_id.to_string(),
                })?;

            if entry.record.progress.is_terminal() {
                (false, entry.record.clone(), false)
            } else {
                entry.cancel_flag.store(true, Ordering::Release);
                if entry.record.progress.state == ExportJobState::Queued {
                    entry.record.progress = ExportJobProgress::cancelled(
                        entry.record.progress.current_frame,
                        entry.record.progress.total_frames,
                    );
                    entry.record.output_paths.clear();
                    entry.record.updated_at = now_rfc3339();
                    (true, entry.record.clone(), true)
                } else {
                    (true, entry.record.clone(), false)
                }
            }
        };

        if emit_now {
            emit_ws_event(ws_tx, &self.ws_sequence, &record);
        }

        Ok(ExportCancelResponse {
            project_dir: canonical_dir.to_string_lossy().into_owned(),
            job_id: job_id.to_string(),
            cancelled,
            job: record,
        })
    }
}

enum ExportExecutionPlan {
    Static {
        planned_rel_paths: Vec<String>,
        total_pages: u64,
    },
    TimedMp4 {
        rel_out: String,
        total_frames: u64,
    },
}

fn lock_store(store: &StdMutex<ExportStore>) -> std::sync::MutexGuard<'_, ExportStore> {
    match store.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn emit_ws_event(
    ws_tx: &broadcast::Sender<WsServerMessage>,
    ws_sequence: &AtomicU64,
    record: &ExportJobRecord,
) {
    let sequence = ws_sequence.fetch_add(1, Ordering::Relaxed);
    let _ = ws_tx.send(WsServerMessage::ExportJobEvent {
        project_dir: record.project_dir.clone(),
        sequence,
        job: record.clone(),
    });
}

fn validate_job_id(job_id: &str) -> Result<(), DaemonError> {
    let trimmed = job_id.trim();
    if trimmed.is_empty()
        || trimmed.len() > 128
        || trimmed.contains('\0')
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
    {
        return Err(DaemonError::InvalidExportRequest {
            reason: "invalid export job_id",
        });
    }
    Ok(())
}

fn validate_output_name(raw: &str) -> Result<&str, DaemonError> {
    if raw.trim().is_empty() {
        return Err(DaemonError::InvalidExportRequest {
            reason: "output_name cannot be empty or whitespace",
        });
    }
    if raw.len() > MAX_OUTPUT_NAME_BYTES {
        return Err(DaemonError::InvalidExportRequest {
            reason: "output_name exceeds maximum allowed byte length",
        });
    }
    if raw.contains('\0') || raw.contains('\\') || raw.starts_with('/') {
        return Err(DaemonError::InvalidExportRequest {
            reason: "output_name must be a safe relative path within exports/",
        });
    }
    for segment in raw.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." || segment.starts_with('.') {
            return Err(DaemonError::InvalidExportRequest {
                reason: "output_name contains forbidden path segment",
            });
        }
    }
    Ok(raw)
}

fn resolve_base_output_name(
    explicit: Option<&str>,
    deliverable_id: &str,
    format: ExportFormat,
    page_count: usize,
) -> Result<String, DaemonError> {
    match explicit {
        Some(raw) => Ok(validate_output_name(raw)?.to_string()),
        None => {
            if format == ExportFormat::Mp4 || format == ExportFormat::Pdf || page_count <= 1 {
                Ok(format!("{deliverable_id}.{}", format.extension()))
            } else {
                Ok(deliverable_id.to_string())
            }
        }
    }
}

fn transition_job<F>(
    store: &StdMutex<ExportStore>,
    ws_tx: &broadcast::Sender<WsServerMessage>,
    ws_sequence: &AtomicU64,
    canonical_dir: &Path,
    job_id: &str,
    mutate: F,
) -> bool
where
    F: FnOnce(&mut ExportJobRecord),
{
    let updated = {
        let mut guard = lock_store(store);
        let Some(entry) = guard.find_mut(canonical_dir, job_id) else {
            return false;
        };
        if entry.record.progress.is_terminal() {
            return false;
        }
        mutate(&mut entry.record);
        entry.record.updated_at = now_rfc3339();
        entry.record.clone()
    };
    emit_ws_event(ws_tx, ws_sequence, &updated);
    true
}

#[allow(clippy::too_many_arguments)]
fn run_export_worker(
    store: &StdMutex<ExportStore>,
    ws_tx: &broadcast::Sender<WsServerMessage>,
    ws_sequence: &AtomicU64,
    canonical_dir: &Path,
    project: &Project,
    job_id: &str,
    deliverable_id: &str,
    composition_id: &str,
    output_dims: (u32, u32),
    format: ExportFormat,
    plan: ExportExecutionPlan,
    cancel_flag: &AtomicBool,
    gpu_slot: &mut Option<OffscreenGpu>,
) {
    let total_frames = match &plan {
        ExportExecutionPlan::Static { total_pages, .. } => *total_pages,
        ExportExecutionPlan::TimedMp4 { total_frames, .. } => *total_frames,
    };

    if cancel_flag.load(Ordering::Acquire) {
        let _ = transition_job(store, ws_tx, ws_sequence, canonical_dir, job_id, |rec| {
            rec.progress = ExportJobProgress::cancelled(0, total_frames);
            rec.output_paths.clear();
        });
        return;
    }

    if !transition_job(store, ws_tx, ws_sequence, canonical_dir, job_id, |rec| {
        rec.progress = ExportJobProgress::running(0, total_frames);
    }) {
        return;
    }

    let gpu = match gpu_slot.as_ref() {
        Some(existing) => existing,
        None => match OffscreenGpu::new() {
            Ok(created) => {
                *gpu_slot = Some(created);
                match gpu_slot.as_ref() {
                    Some(g) => g,
                    None => {
                        let _ = transition_job(
                            store,
                            ws_tx,
                            ws_sequence,
                            canonical_dir,
                            job_id,
                            |rec| {
                                rec.progress = ExportJobProgress::failed(
                                    0,
                                    total_frames,
                                    "failed to initialize offscreen GPU",
                                );
                                rec.output_paths.clear();
                            },
                        );
                        return;
                    }
                }
            }
            Err(err) => {
                let _ = transition_job(store, ws_tx, ws_sequence, canonical_dir, job_id, |rec| {
                    rec.progress = ExportJobProgress::failed(0, total_frames, err.to_string());
                    rec.output_paths.clear();
                });
                return;
            }
        },
    };

    let outcome = match plan {
        ExportExecutionPlan::Static {
            planned_rel_paths,
            total_pages,
        } => execute_static_export(
            gpu,
            store,
            ws_tx,
            ws_sequence,
            canonical_dir,
            project,
            job_id,
            deliverable_id,
            format,
            &planned_rel_paths,
            total_pages,
            cancel_flag,
        ),
        ExportExecutionPlan::TimedMp4 {
            rel_out,
            total_frames,
        } => execute_timed_mp4_export(
            gpu,
            store,
            ws_tx,
            ws_sequence,
            canonical_dir,
            project,
            job_id,
            deliverable_id,
            composition_id,
            output_dims,
            &rel_out,
            total_frames,
            cancel_flag,
        ),
    };

    match outcome {
        WorkerOutcome::Completed(output_paths) => {
            let _ = transition_job(store, ws_tx, ws_sequence, canonical_dir, job_id, |rec| {
                rec.progress = ExportJobProgress::completed(total_frames);
                rec.output_paths = output_paths;
            });
        }
        WorkerOutcome::Cancelled(current_frame) => {
            let _ = transition_job(store, ws_tx, ws_sequence, canonical_dir, job_id, |rec| {
                rec.progress = ExportJobProgress::cancelled(current_frame, total_frames);
                rec.output_paths.clear();
            });
        }
        WorkerOutcome::Failed {
            current_frame,
            error,
        } => {
            let _ = transition_job(store, ws_tx, ws_sequence, canonical_dir, job_id, |rec| {
                rec.progress = ExportJobProgress::failed(current_frame, total_frames, error);
                rec.output_paths.clear();
            });
        }
    }
}

enum WorkerOutcome {
    Completed(Vec<String>),
    Cancelled(u64),
    Failed { current_frame: u64, error: String },
}

#[allow(clippy::too_many_arguments)]
fn execute_static_export(
    gpu: &OffscreenGpu,
    store: &StdMutex<ExportStore>,
    ws_tx: &broadcast::Sender<WsServerMessage>,
    ws_sequence: &AtomicU64,
    canonical_dir: &Path,
    project: &Project,
    job_id: &str,
    deliverable_id: &str,
    format: ExportFormat,
    planned_rel_paths: &[String],
    total_pages: u64,
    cancel_flag: &AtomicBool,
) -> WorkerOutcome {
    let scenes = match eval_deliverable_pages(project, deliverable_id) {
        Ok(s) => s,
        Err(err) => {
            return WorkerOutcome::Failed {
                current_frame: 0,
                error: err.to_string(),
            };
        }
    };

    let mut target_paths = Vec::with_capacity(planned_rel_paths.len());
    for rel in planned_rel_paths {
        match resolve_project_export_path(canonical_dir, rel) {
            Ok(p) => target_paths.push(p),
            Err(err) => {
                return WorkerOutcome::Failed {
                    current_frame: 0,
                    error: err.to_string(),
                };
            }
        }
    }

    let mut renderer = SceneRenderer::new();
    let mut rendered_pages: Vec<RgbaImageBuffer> = Vec::with_capacity(scenes.len());

    for (idx, scene) in scenes.iter().enumerate() {
        let completed_before = idx as u64;
        if cancel_flag.load(Ordering::Acquire) {
            return WorkerOutcome::Cancelled(completed_before);
        }

        let rendered =
            match gpu.render_scene_rgba_with_guides(&mut renderer, canonical_dir, scene, None) {
                Ok(buf) => buf,
                Err(err) => {
                    return WorkerOutcome::Failed {
                        current_frame: completed_before,
                        error: err.to_string(),
                    };
                }
            };
        rendered_pages.push(rendered);

        let completed_now = (idx as u64).saturating_add(1);
        let _ = transition_job(store, ws_tx, ws_sequence, canonical_dir, job_id, |rec| {
            rec.progress = ExportJobProgress::running(completed_now, total_pages);
        });
    }

    if cancel_flag.load(Ordering::Acquire) {
        return WorkerOutcome::Cancelled(total_pages);
    }

    let payloads: Result<Vec<Vec<u8>>, _> = match format {
        ExportFormat::Png => rendered_pages.iter().map(encode_png_bytes).collect(),
        ExportFormat::Jpg => rendered_pages
            .iter()
            .map(|img| encode_jpg_bytes(img, DEFAULT_JPG_QUALITY))
            .collect(),
        ExportFormat::Webp => rendered_pages.iter().map(encode_webp_bytes).collect(),
        ExportFormat::Pdf => encode_pdf_bytes(&rendered_pages).map(|bytes| vec![bytes]),
        ExportFormat::Mp4 => {
            return WorkerOutcome::Failed {
                current_frame: total_pages,
                error: "MP4 export requires timed export pipeline".to_string(),
            };
        }
    };
    let payloads = match payloads {
        Ok(p) => p,
        Err(err) => {
            return WorkerOutcome::Failed {
                current_frame: total_pages,
                error: err.to_string(),
            };
        }
    };

    if cancel_flag.load(Ordering::Acquire) {
        return WorkerOutcome::Cancelled(total_pages);
    }

    let mut written_paths = Vec::with_capacity(target_paths.len());
    for (target_path, bytes) in target_paths.iter().zip(payloads.iter()) {
        if cancel_flag.load(Ordering::Acquire) {
            for prev in &written_paths {
                let _ = fs::remove_file(prev);
            }
            return WorkerOutcome::Cancelled(total_pages);
        }

        let Some(parent_dir) = target_path.parent() else {
            return WorkerOutcome::Failed {
                current_frame: total_pages,
                error: "invalid export parent directory".to_string(),
            };
        };
        let Some(file_name) = target_path.file_name().and_then(|n| n.to_str()) else {
            return WorkerOutcome::Failed {
                current_frame: total_pages,
                error: "invalid export output filename".to_string(),
            };
        };

        if let Err(err) = ensure_project_export_parent_dirs(canonical_dir, parent_dir) {
            return WorkerOutcome::Failed {
                current_frame: total_pages,
                error: err.to_string(),
            };
        }
        let written = match write_atomic(parent_dir, file_name, bytes) {
            Ok(p) => p,
            Err(err) => {
                return WorkerOutcome::Failed {
                    current_frame: total_pages,
                    error: err.to_string(),
                };
            }
        };
        let canonical_out = fs::canonicalize(&written).unwrap_or(written);
        written_paths.push(canonical_out);
    }

    WorkerOutcome::Completed(
        written_paths
            .into_iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect(),
    )
}

#[allow(clippy::too_many_arguments)]
fn execute_timed_mp4_export(
    gpu: &OffscreenGpu,
    store: &StdMutex<ExportStore>,
    ws_tx: &broadcast::Sender<WsServerMessage>,
    ws_sequence: &AtomicU64,
    canonical_dir: &Path,
    project: &Project,
    job_id: &str,
    deliverable_id: &str,
    composition_id: &str,
    output_dims: (u32, u32),
    rel_out: &str,
    total_frames: u64,
    cancel_flag: &AtomicBool,
) -> WorkerOutcome {
    let timeline = match project.compositions.get(composition_id) {
        Some(comp) => match &comp.body {
            CompositionKind::Timed { timeline } => timeline,
            CompositionKind::Static { .. } => {
                return WorkerOutcome::Failed {
                    current_frame: 0,
                    error: "MP4 export requires a timed composition".to_string(),
                };
            }
        },
        None => {
            return WorkerOutcome::Failed {
                current_frame: 0,
                error: format!("missing composition `{composition_id}`"),
            };
        }
    };

    let (output_width, output_height) = output_dims;
    let mut encode_config =
        Mp4EncodeConfig::new(output_width, output_height, timeline.frame_rate, total_frames);
    if let Err(err) = encode_config.validate() {
        return WorkerOutcome::Failed {
            current_frame: 0,
            error: err.to_string(),
        };
    }

    if cancel_flag.load(Ordering::Acquire) {
        return WorkerOutcome::Cancelled(0);
    }

    let audio_plan = match eval_audio_plan(project, composition_id) {
        Ok(p) => p,
        Err(err) => {
            return WorkerOutcome::Failed {
                current_frame: 0,
                error: err.to_string(),
            };
        }
    };
    let mut mixed_audio = match mix_audio_plan(canonical_dir, project, &audio_plan) {
        Ok(m) => m,
        Err(err) => {
            return WorkerOutcome::Failed {
                current_frame: 0,
                error: err.to_string(),
            };
        }
    };
    if let Some(pcm) = mixed_audio.as_mut() {
        let video_duration = match timeline.frame_tick(total_frames) {
            Ok(d) => d,
            Err(err) => {
                return WorkerOutcome::Failed {
                    current_frame: 0,
                    error: err.to_string(),
                };
            }
        };
        let target_frames = match ticks_to_sample_ceil(video_duration, TARGET_AUDIO_SAMPLE_RATE) {
            Ok(n) => usize::try_from(n).unwrap_or(pcm.frame_count()),
            Err(err) => {
                return WorkerOutcome::Failed {
                    current_frame: 0,
                    error: err.to_string(),
                };
            }
        };
        let target_samples = target_frames.saturating_mul(2);
        if pcm.samples.len() < target_samples {
            pcm.samples.resize(target_samples, 0.0);
        }
        encode_config = encode_config.with_audio(AudioEncodeConfig::stereo_48khz());
        if let Err(err) = encode_config.validate() {
            return WorkerOutcome::Failed {
                current_frame: 0,
                error: err.to_string(),
            };
        }
    }

    if cancel_flag.load(Ordering::Acquire) {
        return WorkerOutcome::Cancelled(0);
    }

    let mut encoder = match open_project_h264_mp4_encoder(canonical_dir, rel_out, encode_config, None)
    {
        Ok(enc) => enc,
        Err(err) => {
            return WorkerOutcome::Failed {
                current_frame: 0,
                error: err.to_string(),
            };
        }
    };

    let mut renderer = SceneRenderer::new();
    renderer.ensure_device(gpu.device_key(), gpu.device());
    let mut video_decoders: HashMap<PathBuf, VideoDecoderSession> = HashMap::new();
    let mut audio_frames_fed: usize = 0;

    // Emit progress smoothly without overflowing the WS broadcast ring buffer on long timelines.
    let progress_stride = (total_frames / 100).max(1);

    for frame_idx in 0..total_frames {
        if cancel_flag.load(Ordering::Acquire) {
            drop(encoder);
            return WorkerOutcome::Cancelled(frame_idx);
        }

        let ticks = match timeline.frame_tick(frame_idx) {
            Ok(t) => t,
            Err(err) => {
                drop(encoder);
                return WorkerOutcome::Failed {
                    current_frame: frame_idx,
                    error: err.to_string(),
                };
            }
        };
        let frame = match eval_deliverable_at(project, deliverable_id, ticks) {
            Ok(f) => f,
            Err(err) => {
                drop(encoder);
                return WorkerOutcome::Failed {
                    current_frame: frame_idx,
                    error: err.to_string(),
                };
            }
        };

        for vlayer in frame.video_layers() {
            let Some(media) = project.media.get(&vlayer.media_id) else {
                drop(encoder);
                return WorkerOutcome::Failed {
                    current_frame: frame_idx,
                    error: format!("missing smart_media `{}`", vlayer.media_id),
                };
            };
            let source_path = match resolve_smart_media_path(canonical_dir, media) {
                Ok(p) => p,
                Err(err) => {
                    drop(encoder);
                    return WorkerOutcome::Failed {
                        current_frame: frame_idx,
                        error: err.to_string(),
                    };
                }
            };
            if !video_decoders.contains_key(&source_path)
                && video_decoders.len() >= MAX_CACHED_VIDEO_DECODERS
            {
                video_decoders.clear();
            }
            let session = match video_decoders.entry(source_path.clone()) {
                std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::hash_map::Entry::Vacant(entry) => {
                    match VideoDecoderSession::open(&source_path) {
                        Ok(s) => entry.insert(s),
                        Err(err) => {
                            drop(encoder);
                            return WorkerOutcome::Failed {
                                current_frame: frame_idx,
                                error: err.to_string(),
                            };
                        }
                    }
                }
            };
            let decoded = match session.decode_at(vlayer.source_time) {
                Ok(d) => d,
                Err(err) => {
                    drop(encoder);
                    return WorkerOutcome::Failed {
                        current_frame: frame_idx,
                        error: err.to_string(),
                    };
                }
            };
            let color_space = match decoded.color_space {
                ColorSpace::Bt709 => YuvColorSpace::Bt709,
                ColorSpace::Bt601 => YuvColorSpace::Bt601,
            };
            let color_range = match decoded.color_range {
                ColorRange::Limited => YuvColorRange::Limited,
                ColorRange::Full => YuvColorRange::Full,
            };
            let yuv_key = yuv_layer_cache_key(&vlayer.track_id, &vlayer.clip_id);
            if let Err(err) = renderer.upload_yuv420p(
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
            ) {
                drop(encoder);
                return WorkerOutcome::Failed {
                    current_frame: frame_idx,
                    error: err.to_string(),
                };
            }
        }

        let rendered = match gpu.render_frame_rgba(&mut renderer, canonical_dir, &frame) {
            Ok(r) => r,
            Err(err) => {
                drop(encoder);
                return WorkerOutcome::Failed {
                    current_frame: frame_idx,
                    error: err.to_string(),
                };
            }
        };

        if let Err(err) = encoder.encode_rgba_frame(&rendered.pixels, frame_idx) {
            drop(encoder);
            return WorkerOutcome::Failed {
                current_frame: frame_idx,
                error: err.to_string(),
            };
        }

        if let Some(pcm) = mixed_audio.as_ref() {
            let next_ticks = match timeline.frame_tick(frame_idx.saturating_add(1)) {
                Ok(t) => t,
                Err(err) => {
                    drop(encoder);
                    return WorkerOutcome::Failed {
                        current_frame: frame_idx,
                        error: err.to_string(),
                    };
                }
            };
            let target_audio_frames =
                match ticks_to_sample_floor(next_ticks, TARGET_AUDIO_SAMPLE_RATE) {
                    Ok(n) => usize::try_from(n)
                        .unwrap_or(pcm.frame_count())
                        .min(pcm.frame_count()),
                    Err(err) => {
                        drop(encoder);
                        return WorkerOutcome::Failed {
                            current_frame: frame_idx,
                            error: err.to_string(),
                        };
                    }
                };
            if target_audio_frames > audio_frames_fed {
                let start_idx = audio_frames_fed.saturating_mul(2);
                let end_idx = target_audio_frames.saturating_mul(2);
                if let Some(chunk) = pcm.samples.get(start_idx..end_idx)
                    && let Err(err) = encoder.encode_audio_pcm_f32(chunk)
                {
                    drop(encoder);
                    return WorkerOutcome::Failed {
                        current_frame: frame_idx,
                        error: err.to_string(),
                    };
                }
                audio_frames_fed = target_audio_frames;
            }
        }

        let completed_now = frame_idx.saturating_add(1);
        if completed_now == 1
            || completed_now == total_frames
            || completed_now % progress_stride == 0
        {
            let _ = transition_job(store, ws_tx, ws_sequence, canonical_dir, job_id, |rec| {
                rec.progress = ExportJobProgress::running(completed_now, total_frames);
            });
        }
    }

    if cancel_flag.load(Ordering::Acquire) {
        drop(encoder);
        return WorkerOutcome::Cancelled(total_frames);
    }

    if let Some(pcm) = mixed_audio.as_ref()
        && audio_frames_fed < pcm.frame_count()
    {
        let start_idx = audio_frames_fed.saturating_mul(2);
        if let Some(tail) = pcm.samples.get(start_idx..)
            && let Err(err) = encoder.encode_audio_pcm_f32(tail)
        {
            drop(encoder);
            return WorkerOutcome::Failed {
                current_frame: total_frames,
                error: err.to_string(),
            };
        }
    }

    if cancel_flag.load(Ordering::Acquire) {
        drop(encoder);
        return WorkerOutcome::Cancelled(total_frames);
    }

    let report = match encoder.finish() {
        Ok(r) => r,
        Err(err) => {
            return WorkerOutcome::Failed {
                current_frame: total_frames,
                error: err.to_string(),
            };
        }
    };

    let canonical_out = fs::canonicalize(&report.output_path).unwrap_or(report.output_path);
    WorkerOutcome::Completed(vec![canonical_out.to_string_lossy().into_owned()])
}

fn ensure_project_export_parent_dirs(
    canonical_project: &Path,
    parent_dir: &Path,
) -> Result<(), DaemonError> {
    validate_no_traversal(parent_dir)?;
    let exports_root = match verify_existing_child_within_root(canonical_project, EXPORTS_DIR_NAME)?
    {
        Some(existing) => {
            if !existing.is_dir() {
                return Err(DaemonError::Doc(DocError::NotADirectory { path: existing }));
            }
            existing
        }
        None => {
            let target = canonical_project.join(EXPORTS_DIR_NAME);
            fs::create_dir(&target).map_err(|source| DaemonError::Io {
                path: target.clone(),
                source,
            })?;
            verify_existing_child_within_root(canonical_project, EXPORTS_DIR_NAME)?
                .ok_or_else(|| DaemonError::Doc(DocError::PathTraversal { path: target }))?
        }
    };

    let Ok(rel_parent) = parent_dir.strip_prefix(&exports_root) else {
        return Err(DaemonError::Doc(DocError::PathTraversal {
            path: parent_dir.to_path_buf(),
        }));
    };

    let mut current = exports_root;
    for comp in rel_parent.components() {
        let std::path::Component::Normal(seg) = comp else {
            return Err(DaemonError::Doc(DocError::PathTraversal {
                path: parent_dir.to_path_buf(),
            }));
        };
        let Some(seg_str) = seg.to_str() else {
            return Err(DaemonError::Doc(DocError::PathTraversal {
                path: parent_dir.to_path_buf(),
            }));
        };
        match verify_existing_child_within_root(&current, seg_str)? {
            Some(existing) => {
                if !existing.is_dir() {
                    return Err(DaemonError::Doc(DocError::NotADirectory { path: existing }));
                }
                current = existing;
            }
            None => {
                let next = current.join(seg_str);
                fs::create_dir(&next).map_err(|source| DaemonError::Io {
                    path: next.clone(),
                    source,
                })?;
                current = verify_existing_child_within_root(&current, seg_str)?
                    .ok_or_else(|| DaemonError::Doc(DocError::PathTraversal { path: next }))?;
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_name_validation_rejects_traversal_hidden_absolute_and_nul() {
        for bad in [
            "",
            "   ",
            "../escape.png",
            "/etc/passwd",
            "sub/../../escape.png",
            "nested\\escape.png",
            "bad\0name.png",
            ".hidden.png",
            "sub/.hidden/file.png",
            "a//b.png",
            "trailing/",
        ] {
            assert!(
                validate_output_name(bad).is_err(),
                "expected `{bad:?}` to be rejected"
            );
        }
        assert_eq!(validate_output_name("hero.png").ok(), Some("hero.png"));
        assert_eq!(
            validate_output_name("social/hero-01.webp").ok(),
            Some("social/hero-01.webp")
        );
    }
}
