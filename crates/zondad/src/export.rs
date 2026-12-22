use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};

use tokio::sync::{Mutex as AsyncMutex, Semaphore, broadcast};
use tokio::task::JoinHandle;
use zonda_doc::{
    CompositionKind, DocError, ExportFormat, Project, ensure_project_export_parent_dirs, eval,
    eval_audio_plan, eval_deliverable_at, eval_deliverable_pages, format_export_page_rel_path,
    resolve_export_path_in_dir, resolve_project_export_path, resolve_smart_media_path,
    validate_identifier, write_atomic,
};
use zonda_media::{
    AudioEncodeConfig, ColorRange, ColorSpace, ExportJobProgress, ExportJobState,
    MAX_AUDIO_MIX_SAMPLES, MediaError, Mp4EncodeConfig, Mp4EncodeReport, TARGET_AUDIO_SAMPLE_RATE,
    VideoDecoderSession, mix_audio_plan, open_h264_mp4_encoder_in_dir,
    open_project_h264_mp4_encoder, ticks_to_sample_ceil, ticks_to_sample_floor,
};
use zonda_render::{
    DEFAULT_JPG_QUALITY, OffscreenGpu, ProjectFonts, RgbaImageBuffer, SceneRenderer, Yuv420pPlaneData,
    YuvColorRange, YuvColorSpace, encode_jpg_bytes, encode_pdf_bytes, encode_png_bytes,
    encode_webp_bytes, yuv_layer_cache_key,
};

use crate::error::DaemonError;
use crate::protocol::{
    ExportCancelResponse, ExportJobListResponse, ExportJobRecord, ExportJobResponse,
    ExportStartRequest, WsServerMessage,
};
use crate::time::now_rfc3339;

const MAX_TRACKED_PROJECTS: usize = 64;
const MAX_TRACKED_JOBS_PER_PROJECT: usize = 64;
const MAX_ACTIVE_EXPORT_JOBS: usize = 8;
const MAX_OUTPUT_NAME_BYTES: usize = 256;
const MAX_CACHED_VIDEO_DECODERS: usize = 16;

struct TrackedJobEntry {
    record: ExportJobRecord,
    cancel_flag: Arc<AtomicBool>,
    task_handle: Option<JoinHandle<()>>,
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
        if !self.by_project.contains_key(&project_dir)
            && self.by_project.len() >= MAX_TRACKED_PROJECTS
            && let Some(evict_key) = self
                .by_project
                .iter()
                .filter(|(_, jobs)| jobs.iter().all(|e| e.record.progress.is_terminal()))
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

/// Parameters for the shared timed H.264/AAC MP4 export pipeline used by `zondad` and `zonda` CLI.
pub struct TimedMp4ExportRequest<'a> {
    pub canonical_dir: &'a Path,
    pub project: &'a Project,
    pub deliverable_id: Option<&'a str>,
    pub composition_id: &'a str,
    pub output_width: u32,
    pub output_height: u32,
    pub rel_out: &'a str,
    pub out_dir: Option<&'a Path>,
    pub cancel_flag: Option<&'a AtomicBool>,
}

/// Outcome returned by [`run_timed_mp4_export`].
pub enum TimedMp4ExportOutcome {
    Completed(Mp4EncodeReport),
    Cancelled { current_frame: u64 },
}

/// Manages asynchronous, tracked Export Jobs for `zondad` and streams progress/terminal updates
/// over the authenticated WebSocket broadcast channel.
pub struct ExportJobManager {
    store: Arc<StdMutex<ExportStore>>,
    worker_permits: Arc<Semaphore>,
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
            worker_permits: Arc::new(Semaphore::new(MAX_ACTIVE_EXPORT_JOBS)),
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

        let permit = Arc::clone(&self.worker_permits)
            .try_acquire_owned()
            .map_err(|_| DaemonError::TooManyActiveExports {
                limit: MAX_ACTIVE_EXPORT_JOBS,
            })?;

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

        let store_bg = Arc::clone(&self.store);
        let ws_seq_bg = Arc::clone(&self.ws_sequence);
        let job_id_bg = job_id;
        let deliv_id_bg = deliverable.id.clone();
        let comp_id_bg = deliverable.composition_id.clone();
        let output_dims = (deliverable.width, deliverable.height);

        {
            let mut store = lock_store(&self.store);
            if store.active_job_count() >= MAX_ACTIVE_EXPORT_JOBS {
                return Err(DaemonError::TooManyActiveExports {
                    limit: MAX_ACTIVE_EXPORT_JOBS,
                });
            }

            let ws_tx_bg = ws_tx.clone();
            let dir_bg = canonical_dir.clone();
            let cancel_bg = Arc::clone(&cancel_flag);
            let handle = tokio::spawn(async move {
                let gpu_guard = offscreen_gpu.lock_owned().await;
                let store_panic = Arc::clone(&store_bg);
                let ws_tx_panic = ws_tx_bg.clone();
                let ws_seq_panic = Arc::clone(&ws_seq_bg);
                let dir_panic = dir_bg.clone();
                let job_id_panic = job_id_bg.clone();

                let join_res = tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    let mut gpu_slot = gpu_guard;
                    let ctx = ExportJobContext {
                        store: &store_bg,
                        ws_tx: &ws_tx_bg,
                        ws_sequence: &ws_seq_bg,
                        canonical_dir: &dir_bg,
                        project: &project,
                        job_id: &job_id_bg,
                        cancel_flag: &cancel_bg,
                    };
                    run_export_worker(
                        &ctx,
                        &deliv_id_bg,
                        &comp_id_bg,
                        output_dims,
                        format,
                        plan,
                        &mut gpu_slot,
                    );
                })
                .await;

                if let Err(err) = join_res {
                    let _ = transition_job(
                        &store_panic,
                        &ws_tx_panic,
                        &ws_seq_panic,
                        &dir_panic,
                        &job_id_panic,
                        |rec| {
                            rec.progress = ExportJobProgress::failed(
                                rec.progress.current_frame,
                                total_frames,
                                format!("export worker panicked: {err}"),
                            );
                            rec.output_paths.clear();
                        },
                    );
                }
            });

            store.insert_job(
                canonical_dir,
                TrackedJobEntry {
                    record: record.clone(),
                    cancel_flag,
                    task_handle: Some(handle),
                },
            );
            emit_ws_event(&ws_tx, &self.ws_sequence, &record);
        }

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
    /// (and aborting their parked task so permits and memory are reclaimed) while signaling running
    /// workers to halt cleanly at the next page/frame boundary.
    pub fn cancel_export(
        &self,
        canonical_dir: &Path,
        job_id: &str,
        ws_tx: &broadcast::Sender<WsServerMessage>,
    ) -> Result<ExportCancelResponse, DaemonError> {
        validate_job_id(job_id)?;

        let (cancelled, record) = {
            let mut store = lock_store(&self.store);
            let entry = store
                .find_mut(canonical_dir, job_id)
                .ok_or_else(|| DaemonError::ExportJobNotFound {
                    job_id: job_id.to_string(),
                })?;

            if entry.record.progress.is_terminal() {
                (false, entry.record.clone())
            } else {
                entry.cancel_flag.store(true, Ordering::Release);
                if entry.record.progress.state == ExportJobState::Queued {
                    if let Some(handle) = entry.task_handle.take() {
                        handle.abort();
                    }
                    entry.record.progress = ExportJobProgress::cancelled(
                        entry.record.progress.current_frame,
                        entry.record.progress.total_frames,
                    );
                    entry.record.output_paths.clear();
                    entry.record.updated_at = now_rfc3339();
                    emit_ws_event(ws_tx, &self.ws_sequence, &entry.record);
                    (true, entry.record.clone())
                } else {
                    (true, entry.record.clone())
                }
            }
        };

        Ok(ExportCancelResponse {
            project_dir: canonical_dir.to_string_lossy().into_owned(),
            job_id: job_id.to_string(),
            cancelled,
            job: record,
        })
    }

    /// Returns true if `canonical_dir` currently has any non-terminal (`Queued` or `Running`) export job.
    pub fn has_active_export_for_project(&self, canonical_dir: &Path) -> bool {
        let store = lock_store(&self.store);
        store
            .by_project
            .get(canonical_dir)
            .is_some_and(|entries| entries.iter().any(|e| !e.record.progress.is_terminal()))
    }

    /// Removes completed/cancelled/failed export job records for `canonical_dir` when no jobs are active.
    pub fn clear_terminal_exports_for_project(&self, canonical_dir: &Path) {
        let mut store = lock_store(&self.store);
        let all_terminal = store
            .by_project
            .get(canonical_dir)
            .is_some_and(|entries| entries.iter().all(|e| e.record.progress.is_terminal()));
        if all_terminal {
            let _ = store.by_project.remove(canonical_dir);
        }
    }

    /// Cancels all active and queued Export Jobs during graceful daemon shutdown.
    pub fn cancel_all(&self) {
        let mut store = lock_store(&self.store);
        let now = now_rfc3339();
        for entry in store.by_project.values_mut().flatten() {
            if entry.record.progress.is_terminal() {
                continue;
            }
            entry.cancel_flag.store(true, Ordering::Release);
            if entry.record.progress.state == ExportJobState::Queued {
                if let Some(handle) = entry.task_handle.take() {
                    handle.abort();
                }
                entry.record.progress = ExportJobProgress::cancelled(
                    entry.record.progress.current_frame,
                    entry.record.progress.total_frames,
                );
                entry.record.output_paths.clear();
                entry.record.updated_at = now.clone();
            }
        }
    }
}

/// Executes the timed H.264/AAC MP4 render-and-encode pipeline with bounded audio mixing,
/// bounded video-decoder caching, optional cancellation polling, and per-frame progress callbacks.
pub fn run_timed_mp4_export(
    gpu: &OffscreenGpu,
    req: &TimedMp4ExportRequest<'_>,
    on_frame: &mut dyn FnMut(u64, u64),
) -> Result<TimedMp4ExportOutcome, DaemonError> {
    let timeline = match req.project.compositions.get(req.composition_id) {
        Some(comp) => match &comp.body {
            CompositionKind::Timed { timeline } => timeline,
            CompositionKind::Static { pages: _ } => {
                return Err(DaemonError::Doc(DocError::InvalidField {
                    field: "composition.body",
                    reason: "MP4 export requires a timed composition",
                }));
            }
        },
        None => {
            return Err(DaemonError::Doc(DocError::MissingReference {
                kind: "composition",
                id: req.composition_id.to_string(),
            }));
        }
    };

    let total_frames = timeline.frame_count()?;
    let mut encode_config = Mp4EncodeConfig::new(
        req.output_width,
        req.output_height,
        timeline.frame_rate,
        total_frames,
    );
    encode_config.validate()?;

    // Pre-validate output path strictly before creating directories or initializing encoders.
    match req.out_dir {
        Some(dir) => {
            let _ = resolve_export_path_in_dir(dir, req.rel_out)?;
        }
        None => {
            let _ = resolve_project_export_path(req.canonical_dir, req.rel_out)?;
        }
    }

    if is_cancelled(req.cancel_flag) {
        return Ok(TimedMp4ExportOutcome::Cancelled { current_frame: 0 });
    }

    let audio_plan = eval_audio_plan(req.project, req.composition_id)?;
    let mut mixed_audio = mix_audio_plan(req.canonical_dir, req.project, &audio_plan)?;
    if let Some(pcm) = mixed_audio.as_mut() {
        let video_duration = timeline.frame_tick(total_frames)?;
        let target_frames_u64 = ticks_to_sample_ceil(video_duration, TARGET_AUDIO_SAMPLE_RATE)?;
        if target_frames_u64 > MAX_AUDIO_MIX_SAMPLES {
            return Err(DaemonError::Media(MediaError::EncodeFailed {
                message: format!(
                    "audio mix sample count {target_frames_u64} exceeds maximum supported limit ({MAX_AUDIO_MIX_SAMPLES})"
                ),
            }));
        }
        let target_frames = usize::try_from(target_frames_u64).map_err(|_| {
            DaemonError::Media(MediaError::EncodeFailed {
                message: "audio mix sample count overflows usize".to_string(),
            })
        })?;
        let target_samples = target_frames.checked_mul(2).ok_or_else(|| {
            DaemonError::Media(MediaError::EncodeFailed {
                message: "audio mix buffer length overflow".to_string(),
            })
        })?;
        if pcm.samples.len() < target_samples {
            pcm.samples.resize(target_samples, 0.0);
        }
        encode_config = encode_config.with_audio(AudioEncodeConfig::stereo_48khz());
        encode_config.validate()?;
    }

    if is_cancelled(req.cancel_flag) {
        return Ok(TimedMp4ExportOutcome::Cancelled { current_frame: 0 });
    }

    let mut encoder = match req.out_dir {
        Some(dir) => open_h264_mp4_encoder_in_dir(dir, req.rel_out, encode_config, None)?,
        None => open_project_h264_mp4_encoder(req.canonical_dir, req.rel_out, encode_config, None)?,
    };

    let mut renderer = SceneRenderer::for_export();
    renderer.set_project_fonts(&ProjectFonts::load(req.canonical_dir, req.project));
    renderer.ensure_device(gpu.device_key(), gpu.device());
    let mut video_decoders: HashMap<PathBuf, VideoDecoderSession> = HashMap::new();
    let mut audio_frames_fed: usize = 0;

    for frame_idx in 0..total_frames {
        if is_cancelled(req.cancel_flag) {
            drop(encoder);
            return Ok(TimedMp4ExportOutcome::Cancelled {
                current_frame: frame_idx,
            });
        }

        let ticks = timeline.frame_tick(frame_idx)?;
        let frame = match req.deliverable_id {
            Some(deliv_id) => eval_deliverable_at(req.project, deliv_id, ticks)?,
            None => eval(req.project, req.composition_id, ticks)?,
        };

        for vlayer in frame.video_layers() {
            let media = req
                .project
                .media
                .get(&vlayer.media_id)
                .ok_or_else(|| {
                    DaemonError::Doc(DocError::MissingReference {
                        kind: "smart_media",
                        id: vlayer.media_id.clone(),
                    })
                })?;
            let source_path = resolve_smart_media_path(req.canonical_dir, media)?;
            if !video_decoders.contains_key(&source_path)
                && video_decoders.len() >= MAX_CACHED_VIDEO_DECODERS
            {
                video_decoders.clear();
            }
            let session = match video_decoders.entry(source_path.clone()) {
                std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::hash_map::Entry::Vacant(entry) => {
                    entry.insert(VideoDecoderSession::open(&source_path)?)
                }
            };
            let decoded = session.decode_at(vlayer.source_time)?;
            let color_space = match decoded.color_space {
                ColorSpace::Bt709 => YuvColorSpace::Bt709,
                ColorSpace::Bt601 => YuvColorSpace::Bt601,
            };
            let color_range = match decoded.color_range {
                ColorRange::Limited => YuvColorRange::Limited,
                ColorRange::Full => YuvColorRange::Full,
            };
            let yuv_key = yuv_layer_cache_key(&vlayer.track_id, &vlayer.clip_id);
            renderer.upload_yuv420p(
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
            )?;
        }

        let rendered = gpu.render_frame_rgba(&mut renderer, req.canonical_dir, &frame)?;
        encoder.encode_rgba_frame(&rendered.pixels, frame_idx)?;

        if let Some(pcm) = mixed_audio.as_ref() {
            let next_ticks = timeline.frame_tick(frame_idx.saturating_add(1))?;
            let target_audio_frames =
                usize::try_from(ticks_to_sample_floor(next_ticks, TARGET_AUDIO_SAMPLE_RATE)?)
                    .unwrap_or(pcm.frame_count())
                    .min(pcm.frame_count());
            if target_audio_frames > audio_frames_fed {
                let start_idx = audio_frames_fed.saturating_mul(2);
                let end_idx = target_audio_frames.saturating_mul(2);
                if let Some(chunk) = pcm.samples.get(start_idx..end_idx) {
                    encoder.encode_audio_pcm_f32(chunk)?;
                }
                audio_frames_fed = target_audio_frames;
            }
        }

        on_frame(frame_idx.saturating_add(1), total_frames);
    }

    if is_cancelled(req.cancel_flag) {
        drop(encoder);
        return Ok(TimedMp4ExportOutcome::Cancelled {
            current_frame: total_frames,
        });
    }

    if let Some(pcm) = mixed_audio.as_ref()
        && audio_frames_fed < pcm.frame_count()
    {
        let start_idx = audio_frames_fed.saturating_mul(2);
        if let Some(tail) = pcm.samples.get(start_idx..) {
            encoder.encode_audio_pcm_f32(tail)?;
        }
    }

    if is_cancelled(req.cancel_flag) {
        drop(encoder);
        return Ok(TimedMp4ExportOutcome::Cancelled {
            current_frame: total_frames,
        });
    }

    let report = encoder.finish()?;
    Ok(TimedMp4ExportOutcome::Completed(report))
}

fn is_cancelled(flag: Option<&AtomicBool>) -> bool {
    flag.is_some_and(|f| f.load(Ordering::Acquire))
}

struct ExportJobContext<'a> {
    store: &'a StdMutex<ExportStore>,
    ws_tx: &'a broadcast::Sender<WsServerMessage>,
    ws_sequence: &'a AtomicU64,
    canonical_dir: &'a Path,
    project: &'a Project,
    job_id: &'a str,
    cancel_flag: &'a AtomicBool,
}

impl ExportJobContext<'_> {
    fn is_cancelled(&self) -> bool {
        self.cancel_flag.load(Ordering::Acquire)
    }

    fn transition<F>(&self, mutate: F) -> bool
    where
        F: FnOnce(&mut ExportJobRecord),
    {
        transition_job(
            self.store,
            self.ws_tx,
            self.ws_sequence,
            self.canonical_dir,
            self.job_id,
            mutate,
        )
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
    let mut guard = lock_store(store);
    let Some(entry) = guard.find_mut(canonical_dir, job_id) else {
        return false;
    };
    if entry.record.progress.is_terminal() {
        return false;
    }
    mutate(&mut entry.record);
    entry.record.updated_at = now_rfc3339();
    if entry.record.progress.is_terminal() {
        entry.task_handle = None;
    }
    emit_ws_event(ws_tx, ws_sequence, &entry.record);
    true
}

fn cleanup_paths(paths: &[PathBuf]) {
    for path in paths {
        let _ = fs::remove_file(path);
    }
}

fn run_export_worker(
    ctx: &ExportJobContext<'_>,
    deliverable_id: &str,
    composition_id: &str,
    output_dims: (u32, u32),
    format: ExportFormat,
    plan: ExportExecutionPlan,
    gpu_slot: &mut Option<OffscreenGpu>,
) {
    let total_frames = match &plan {
        ExportExecutionPlan::Static { total_pages, .. } => *total_pages,
        ExportExecutionPlan::TimedMp4 { total_frames, .. } => *total_frames,
    };

    if ctx.is_cancelled() {
        let _ = ctx.transition(|rec| {
            rec.progress = ExportJobProgress::cancelled(0, total_frames);
            rec.output_paths.clear();
        });
        return;
    }

    if !ctx.transition(|rec| {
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
                        let _ = ctx.transition(|rec| {
                            rec.progress = ExportJobProgress::failed(
                                0,
                                total_frames,
                                "failed to initialize offscreen GPU",
                            );
                            rec.output_paths.clear();
                        });
                        return;
                    }
                }
            }
            Err(err) => {
                let _ = ctx.transition(|rec| {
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
            ctx,
            deliverable_id,
            format,
            &planned_rel_paths,
            total_pages,
        ),
        ExportExecutionPlan::TimedMp4 {
            rel_out,
            total_frames,
        } => execute_timed_mp4_export(
            gpu,
            ctx,
            deliverable_id,
            composition_id,
            output_dims,
            &rel_out,
            total_frames,
        ),
    };

    match outcome {
        WorkerOutcome::Completed(output_paths) => {
            let _ = ctx.transition(|rec| {
                rec.progress = ExportJobProgress::completed(total_frames);
                rec.output_paths = output_paths;
            });
        }
        WorkerOutcome::Cancelled(current_frame) => {
            let _ = ctx.transition(|rec| {
                rec.progress = ExportJobProgress::cancelled(current_frame, total_frames);
                rec.output_paths.clear();
            });
        }
        WorkerOutcome::Failed {
            current_frame,
            error,
        } => {
            let _ = ctx.transition(|rec| {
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

fn execute_static_export(
    gpu: &OffscreenGpu,
    ctx: &ExportJobContext<'_>,
    deliverable_id: &str,
    format: ExportFormat,
    planned_rel_paths: &[String],
    total_pages: u64,
) -> WorkerOutcome {
    let scenes = match eval_deliverable_pages(ctx.project, deliverable_id) {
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
        match resolve_project_export_path(ctx.canonical_dir, rel) {
            Ok(p) => target_paths.push(p),
            Err(err) => {
                return WorkerOutcome::Failed {
                    current_frame: 0,
                    error: err.to_string(),
                };
            }
        }
    }

    let mut renderer = SceneRenderer::for_export();
    renderer.set_project_fonts(&ProjectFonts::load(ctx.canonical_dir, ctx.project));
    let mut rendered_pages: Vec<RgbaImageBuffer> = Vec::with_capacity(scenes.len());

    for (idx, scene) in scenes.iter().enumerate() {
        let completed_before = idx as u64;
        if ctx.is_cancelled() {
            return WorkerOutcome::Cancelled(completed_before);
        }

        let rendered =
            match gpu.render_scene_rgba_with_guides(&mut renderer, ctx.canonical_dir, scene, None) {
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
        let _ = ctx.transition(|rec| {
            rec.progress = ExportJobProgress::running(completed_now, total_pages);
        });
    }

    if ctx.is_cancelled() {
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

    if ctx.is_cancelled() {
        return WorkerOutcome::Cancelled(total_pages);
    }

    let mut written_paths = Vec::with_capacity(target_paths.len());
    for (target_path, bytes) in target_paths.iter().zip(payloads.iter()) {
        if ctx.is_cancelled() {
            cleanup_paths(&written_paths);
            return WorkerOutcome::Cancelled(total_pages);
        }

        let Some(parent_dir) = target_path.parent() else {
            cleanup_paths(&written_paths);
            return WorkerOutcome::Failed {
                current_frame: total_pages,
                error: "invalid export parent directory".to_string(),
            };
        };
        let Some(file_name) = target_path.file_name().and_then(|n| n.to_str()) else {
            cleanup_paths(&written_paths);
            return WorkerOutcome::Failed {
                current_frame: total_pages,
                error: "invalid export output filename".to_string(),
            };
        };

        if let Err(err) = ensure_project_export_parent_dirs(ctx.canonical_dir, parent_dir) {
            cleanup_paths(&written_paths);
            return WorkerOutcome::Failed {
                current_frame: total_pages,
                error: err.to_string(),
            };
        }
        let written = match write_atomic(parent_dir, file_name, bytes) {
            Ok(p) => p,
            Err(err) => {
                cleanup_paths(&written_paths);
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

fn execute_timed_mp4_export(
    gpu: &OffscreenGpu,
    ctx: &ExportJobContext<'_>,
    deliverable_id: &str,
    composition_id: &str,
    output_dims: (u32, u32),
    rel_out: &str,
    total_frames: u64,
) -> WorkerOutcome {
    let (output_width, output_height) = output_dims;
    let progress_stride = (total_frames / 100).max(1);
    let mut last_frame = 0u64;

    let req = TimedMp4ExportRequest {
        canonical_dir: ctx.canonical_dir,
        project: ctx.project,
        deliverable_id: Some(deliverable_id),
        composition_id,
        output_width,
        output_height,
        rel_out,
        out_dir: None,
        cancel_flag: Some(ctx.cancel_flag),
    };

    let outcome = run_timed_mp4_export(gpu, &req, &mut |completed_now, total| {
        last_frame = completed_now;
        if completed_now == 1 || completed_now == total || completed_now % progress_stride == 0 {
            let _ = ctx.transition(|rec| {
                rec.progress = ExportJobProgress::running(completed_now, total);
            });
        }
    });

    match outcome {
        Ok(TimedMp4ExportOutcome::Completed(report)) => {
            let canonical_out = fs::canonicalize(&report.output_path).unwrap_or(report.output_path);
            WorkerOutcome::Completed(vec![canonical_out.to_string_lossy().into_owned()])
        }
        Ok(TimedMp4ExportOutcome::Cancelled { current_frame }) => {
            WorkerOutcome::Cancelled(current_frame)
        }
        Err(err) => WorkerOutcome::Failed {
            current_frame: last_frame,
            error: err.to_string(),
        },
    }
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
            validate_output_name("social/instagram-story.png").ok(),
            Some("social/instagram-story.png")
        );
    }

    #[test]
    fn active_export_guard_and_terminal_cleanup_are_project_scoped() {
        let manager = ExportJobManager::new();
        let proj_a = PathBuf::from("/tmp/zonda-export-a");
        let proj_b = PathBuf::from("/tmp/zonda-export-b");

        assert!(!manager.has_active_export_for_project(&proj_a));

        let make_entry = |proj: &Path, job_id: &str, progress: ExportJobProgress| TrackedJobEntry {
            record: ExportJobRecord {
                job_id: job_id.to_string(),
                project_dir: proj.to_string_lossy().into_owned(),
                deliverable_id: "deliv-1".to_string(),
                deliverable_name: "Poster".to_string(),
                composition_id: "comp-1".to_string(),
                format: ExportFormat::Png,
                progress,
                output_paths: Vec::new(),
                created_at: "2026-12-19T10:00:00Z".to_string(),
                updated_at: "2026-12-19T10:00:00Z".to_string(),
            },
            cancel_flag: Arc::new(AtomicBool::new(false)),
            task_handle: None,
        };

        {
            let mut store = lock_store(&manager.store);
            store.insert_job(
                proj_a.clone(),
                make_entry(&proj_a, "job-queued", ExportJobProgress::queued(10)),
            );
            store.insert_job(
                proj_b.clone(),
                make_entry(&proj_b, "job-done", ExportJobProgress::completed(10)),
            );
        }

        // Queued job on proj_a counts as active; completed job on proj_b is terminal.
        assert!(manager.has_active_export_for_project(&proj_a));
        assert!(!manager.has_active_export_for_project(&proj_b));

        // Cleanup must refuse to drop proj_a while active, and must clear proj_b cleanly.
        manager.clear_terminal_exports_for_project(&proj_a);
        assert_eq!(manager.list_exports(&proj_a).jobs.len(), 1);

        manager.clear_terminal_exports_for_project(&proj_b);
        assert!(manager.list_exports(&proj_b).jobs.is_empty());

        // Transition proj_a to Running -> still active; then Failed -> terminal and clearable.
        {
            let mut store = lock_store(&manager.store);
            let entry = store.find_mut(&proj_a, "job-queued").expect("entry");
            entry.record.progress = ExportJobProgress::running(3, 10);
        }
        assert!(manager.has_active_export_for_project(&proj_a));

        {
            let mut store = lock_store(&manager.store);
            let entry = store.find_mut(&proj_a, "job-queued").expect("entry");
            entry.record.progress = ExportJobProgress::failed(3, 10, "disk full");
        }
        assert!(!manager.has_active_export_for_project(&proj_a));

        manager.clear_terminal_exports_for_project(&proj_a);
        assert!(manager.list_exports(&proj_a).jobs.is_empty());
    }
}
