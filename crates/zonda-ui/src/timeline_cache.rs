use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use zonda_doc::{
    DocError, INTERNALS_DIR_NAME, MediaKind, ParseLimits, Project, SmartMedia, read_bounded_file,
    resolve_smart_media_path, validate_json_depth, validate_no_traversal,
    verify_existing_child_within_root,
};
use zonda_media::{
    ColorRange, ColorSpace, VideoDecoderSession, VideoFrame, WakeupCallback,
    decode_audio_pcm_range_48k_stereo,
};
use zonda_render::{RgbaImageBuffer, decode_png_bytes, encode_png_bytes};
use zonda_time::{Rational, Ticks};

/// Subdirectory under `<project>/.zonda/` storing regenerable preview caches.
pub const CACHE_DIR_NAME: &str = "cache";
/// Subdirectory under `<project>/.zonda/cache/` storing filmstrip and overlay thumbnail PNGs.
pub const THUMBNAILS_DIR_NAME: &str = "thumbnails";
/// Subdirectory under `<project>/.zonda/cache/` storing audio waveform peak JSON files.
pub const WAVEFORMS_DIR_NAME: &str = "waveforms";

/// Default filmstrip tile count per video clip.
pub const DEFAULT_FILMSTRIP_TILES: u32 = 4;
/// Default filmstrip tile width in pixels.
pub const DEFAULT_THUMB_TILE_WIDTH: u32 = 48;
/// Default filmstrip tile height in pixels.
pub const DEFAULT_THUMB_TILE_HEIGHT: u32 = 27;
/// Default audio waveform peak bin count per clip.
pub const DEFAULT_WAVEFORM_BINS: usize = 48;
/// Default rendered RGBA8 waveform strip width in pixels.
pub const DEFAULT_WAVEFORM_STRIP_WIDTH: u32 = 192;
/// Default rendered RGBA8 waveform strip height in pixels.
pub const DEFAULT_WAVEFORM_STRIP_HEIGHT: u32 = 24;

const WAVEFORM_CACHE_SCHEMA_VERSION: u32 = 1;
const MAX_THUMBNAIL_PNG_BYTES: usize = 4 * 1024 * 1024;
const MAX_WAVEFORM_JSON_BYTES: usize = 256 * 1024;
const MAX_WAVEFORM_JSON_DEPTH: usize = 8;
const MAX_WAVEFORM_BINS: usize = 4_096;
const MAX_OVERLAY_IMAGE_BYTES: usize = 16 * 1024 * 1024;

static CACHE_TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Error)]
pub enum TimelineCacheError {
    #[error("document/path validation error: {0}")]
    Doc(#[from] DocError),

    #[error("media decode error: {0}")]
    Media(#[from] zonda_media::MediaError),

    #[error("image encode/decode error: {0}")]
    Render(#[from] zonda_render::RenderError),

    #[error("I/O error at `{path}`: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("invalid cache parameter `{field}`: {reason}")]
    InvalidParam {
        field: &'static str,
        reason: &'static str,
    },
}

/// Regenerable clip filmstrip thumbnail loaded from or persisted to `<project>/.zonda/cache/thumbnails/`.
#[derive(Clone, Debug)]
pub struct CachedFilmstrip {
    pub cache_path: PathBuf,
    pub width: u32,
    pub height: u32,
    pub rgba: Arc<[u8]>,
    pub from_cache: bool,
}

/// Regenerable audio waveform peak summary persisted under `<project>/.zonda/cache/waveforms/`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WaveformPeakCache {
    pub schema_version: u32,
    pub media_sha256: String,
    pub source_in_ticks: i64,
    pub source_duration_ticks: i64,
    pub bin_count: usize,
    pub peaks: Vec<f32>,
}

/// Loaded waveform peak cache plus its canonical on-disk path under `<project>/.zonda/cache/waveforms/`.
#[derive(Clone, Debug)]
pub struct CachedWaveform {
    pub cache_path: PathBuf,
    pub peaks: Vec<f32>,
    pub from_cache: bool,
}

/// Classification of a clip's cached visual strip.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ClipVisualKind {
    VideoFilmstrip,
    OverlayImage,
    AudioWaveform,
}

/// Content-addressed key for an in-memory timeline clip visual (`Pixels`), independent of document
/// revision or clip ID so unrelated transactions and untouched clips reuse existing `Pixels` with
/// zero disk I/O or decoding.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TimelineCacheContentKey {
    pub project_dir: PathBuf,
    pub media_id: String,
    pub media_sha256: String,
    pub kind: ClipVisualKind,
    pub source_in: Ticks,
    pub source_duration: Ticks,
}

/// Background cache job carrying only the self-contained metadata needed to load from
/// `<project>/.zonda/cache/` or decode/generate off the UI thread.
#[derive(Clone, Debug)]
pub struct TimelineCacheJob {
    pub key: TimelineCacheContentKey,
    pub media: SmartMedia,
}

/// Completed RGBA8 visual strip produced by [`TimelineCacheWorker`] on its background thread.
#[derive(Clone, Debug)]
pub struct TimelineCacheResult {
    pub key: TimelineCacheContentKey,
    pub width: u32,
    pub height: u32,
    pub rgba: Arc<[u8]>,
    pub from_disk_cache: bool,
    pub failed: bool,
}

/// Snapshot of [`TimelineCacheWorker`] counters for observability and tests.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TimelineCacheWorkerStats {
    pub submitted_jobs: u64,
    pub completed_jobs: u64,
    pub disk_cache_hits: u64,
    pub disk_cache_misses: u64,
    pub failed_jobs: u64,
}

/// Mapping of active `clip_id -> TimelineCacheContentKey` plus the deduplicated list of cache jobs
/// required for a timed Composition.
#[derive(Clone, Debug, Default)]
pub struct CompositionCachePlan {
    pub clip_keys: HashMap<String, TimelineCacheContentKey>,
    pub jobs: Vec<TimelineCacheJob>,
}

/// Collects content-addressed cache keys for every video, overlay, and audio clip in
/// `composition_id`, deduplicating identical `(media, source range)` jobs.
pub fn collect_composition_cache_plan(
    project_dir: &Path,
    project: &Project,
    composition_id: &str,
) -> CompositionCachePlan {
    let mut plan = CompositionCachePlan::default();
    let Some(timeline) = crate::timeline::get_timed_timeline(project, composition_id) else {
        return plan;
    };

    let mut seen_keys = HashSet::new();
    let mut push_clip = |clip_id: &str,
                         media_id: &str,
                         kind: ClipVisualKind,
                         source_in: Ticks,
                         source_duration: Ticks| {
        let Some(media) = project.media.get(media_id) else {
            return;
        };
        let key = TimelineCacheContentKey {
            project_dir: project_dir.to_path_buf(),
            media_id: media_id.to_string(),
            media_sha256: media.sha256.clone(),
            kind,
            source_in,
            source_duration,
        };
        plan.clip_keys.insert(clip_id.to_string(), key.clone());
        if seen_keys.insert(key.clone()) {
            plan.jobs.push(TimelineCacheJob {
                key,
                media: media.clone(),
            });
        }
    };

    for track in &timeline.tracks {
        for clip in &track.clips {
            match track.kind {
                zonda_doc::TrackKind::Video => {
                    let source_dur = scaled_source_duration(clip.duration, clip.playback_rate);
                    push_clip(
                        &clip.id,
                        &clip.media_id,
                        ClipVisualKind::VideoFilmstrip,
                        clip.source_in,
                        source_dur,
                    );
                }
                zonda_doc::TrackKind::Overlay => {
                    // Still image thumbnails do not depend on timeline trim/split range.
                    push_clip(
                        &clip.id,
                        &clip.media_id,
                        ClipVisualKind::OverlayImage,
                        Ticks::ZERO,
                        Ticks::ZERO,
                    );
                }
                zonda_doc::TrackKind::Caption => {}
            }
        }
    }

    for audio_track in project.audio_tracks(composition_id) {
        for clip in &audio_track.clips {
            let source_dur = scaled_source_duration(clip.duration, clip.playback_rate);
            push_clip(
                &clip.id,
                &clip.media_id,
                ClipVisualKind::AudioWaveform,
                clip.source_in,
                source_dur,
            );
        }
    }

    plan
}

struct CacheWorkerQueue {
    pending: VecDeque<TimelineCacheJob>,
    in_flight: usize,
    shutdown: bool,
}

#[derive(Default)]
struct WorkerAtomicStats {
    submitted_jobs: AtomicU64,
    completed_jobs: AtomicU64,
    disk_cache_hits: AtomicU64,
    disk_cache_misses: AtomicU64,
    failed_jobs: AtomicU64,
}

/// Dedicated background worker loading and generating timeline clip filmstrips and windowed audio
/// waveforms under `<project>/.zonda/cache/` off the 120Hz UI thread, waking the UI via an opaque
/// [`WakeupCallback`] (zero UI framework imports; ADR-0001).
pub struct TimelineCacheWorker {
    queue: Arc<(Mutex<CacheWorkerQueue>, Condvar)>,
    results_rx: Mutex<mpsc::Receiver<TimelineCacheResult>>,
    stats: Arc<WorkerAtomicStats>,
    worker: Option<JoinHandle<()>>,
}

impl TimelineCacheWorker {
    /// Spawns a background cache worker thread that invokes `wakeup` whenever a clip visual finishes.
    pub fn start(wakeup: WakeupCallback) -> Self {
        let queue = Arc::new((
            Mutex::new(CacheWorkerQueue {
                pending: VecDeque::new(),
                in_flight: 0,
                shutdown: false,
            }),
            Condvar::new(),
        ));
        let (results_tx, results_rx) = mpsc::channel();
        let stats = Arc::new(WorkerAtomicStats::default());

        let worker_queue = Arc::clone(&queue);
        let worker_stats = Arc::clone(&stats);

        let worker = thread::Builder::new()
            .name("zonda-timeline-cache".to_string())
            .spawn(move || {
                run_cache_worker_loop(worker_queue, results_tx, worker_stats, wakeup);
            })
            .ok();

        Self {
            queue,
            results_rx: Mutex::new(results_rx),
            stats,
            worker,
        }
    }

    /// Enqueues missing clip cache jobs non-blockingly and wakes the background worker.
    pub fn submit_jobs(&self, jobs: Vec<TimelineCacheJob>) {
        if jobs.is_empty() {
            return;
        }
        let count = jobs.len() as u64;
        self.stats.submitted_jobs.fetch_add(count, Ordering::SeqCst);
        let (lock, cvar) = &*self.queue;
        let mut guard = lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.shutdown {
            return;
        }
        for job in jobs {
            guard.pending.push_back(job);
        }
        cvar.notify_all();
    }

    /// Non-blockingly drains all completed clip visuals ready for UI texture wrapping.
    pub fn drain_results(&self) -> Vec<TimelineCacheResult> {
        let rx = self
            .results_rx
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut out = Vec::new();
        while let Ok(item) = rx.try_recv() {
            out.push(item);
        }
        out
    }

    /// Waits up to `timeout` until all queued and in-flight cache jobs finish (used in
    /// deterministic headless snapshot runs and tests; never called on the live 120Hz UI thread).
    pub fn wait_until_idle(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let (lock, cvar) = &*self.queue;
        let mut guard = lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        loop {
            if guard.shutdown || (guard.pending.is_empty() && guard.in_flight == 0) {
                return true;
            }
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let remaining = deadline.saturating_duration_since(now);
            let (next, _) = cvar
                .wait_timeout(guard, remaining)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard = next;
        }
    }

    /// Returns a lock-free snapshot of worker job and disk hit/miss counters.
    pub fn stats(&self) -> TimelineCacheWorkerStats {
        TimelineCacheWorkerStats {
            submitted_jobs: self.stats.submitted_jobs.load(Ordering::SeqCst),
            completed_jobs: self.stats.completed_jobs.load(Ordering::SeqCst),
            disk_cache_hits: self.stats.disk_cache_hits.load(Ordering::SeqCst),
            disk_cache_misses: self.stats.disk_cache_misses.load(Ordering::SeqCst),
            failed_jobs: self.stats.failed_jobs.load(Ordering::SeqCst),
        }
    }

    /// Signals clean shutdown and joins the background worker thread.
    pub fn stop(&mut self) {
        {
            let (lock, cvar) = &*self.queue;
            let mut guard = lock
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.shutdown = true;
            guard.pending.clear();
            cvar.notify_all();
        }
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for TimelineCacheWorker {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run_cache_worker_loop(
    queue: Arc<(Mutex<CacheWorkerQueue>, Condvar)>,
    results_tx: mpsc::Sender<TimelineCacheResult>,
    stats: Arc<WorkerAtomicStats>,
    wakeup: WakeupCallback,
) {
    loop {
        let job = {
            let (lock, cvar) = &*queue;
            let mut guard = lock
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            loop {
                if guard.shutdown {
                    return;
                }
                if let Some(next) = guard.pending.pop_front() {
                    guard.in_flight = guard.in_flight.saturating_add(1);
                    break next;
                }
                guard = cvar
                    .wait(guard)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
            }
        };

        let result = execute_cache_job(&job);
        if result.failed {
            stats.failed_jobs.fetch_add(1, Ordering::SeqCst);
        } else if result.from_disk_cache {
            stats.disk_cache_hits.fetch_add(1, Ordering::SeqCst);
        } else {
            stats.disk_cache_misses.fetch_add(1, Ordering::SeqCst);
        }
        stats.completed_jobs.fetch_add(1, Ordering::SeqCst);

        let _ = results_tx.send(result);
        wakeup();

        {
            let (lock, cvar) = &*queue;
            let mut guard = lock
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.in_flight = guard.in_flight.saturating_sub(1);
            cvar.notify_all();
        }
    }
}

fn execute_cache_job(job: &TimelineCacheJob) -> TimelineCacheResult {
    let key = &job.key;
    match key.kind {
        ClipVisualKind::VideoFilmstrip => {
            match load_or_generate_video_filmstrip_for_media(
                &key.project_dir,
                &job.media,
                key.source_in,
                key.source_duration,
                DEFAULT_FILMSTRIP_TILES,
                DEFAULT_THUMB_TILE_WIDTH,
                DEFAULT_THUMB_TILE_HEIGHT,
            ) {
                Ok(strip) => TimelineCacheResult {
                    key: key.clone(),
                    width: strip.width,
                    height: strip.height,
                    rgba: strip.rgba,
                    from_disk_cache: strip.from_cache,
                    failed: false,
                },
                Err(_) => TimelineCacheResult {
                    key: key.clone(),
                    width: 0,
                    height: 0,
                    rgba: Arc::from([]),
                    from_disk_cache: false,
                    failed: true,
                },
            }
        }
        ClipVisualKind::OverlayImage => {
            match load_or_generate_image_thumbnail_for_media(
                &key.project_dir,
                &job.media,
                DEFAULT_THUMB_TILE_WIDTH,
                DEFAULT_THUMB_TILE_HEIGHT,
            ) {
                Ok(thumb) => TimelineCacheResult {
                    key: key.clone(),
                    width: thumb.width,
                    height: thumb.height,
                    rgba: thumb.rgba,
                    from_disk_cache: thumb.from_cache,
                    failed: false,
                },
                Err(_) => TimelineCacheResult {
                    key: key.clone(),
                    width: 0,
                    height: 0,
                    rgba: Arc::from([]),
                    from_disk_cache: false,
                    failed: true,
                },
            }
        }
        ClipVisualKind::AudioWaveform => {
            match load_or_generate_waveform_peaks_for_media(
                &key.project_dir,
                &job.media,
                key.source_in,
                key.source_duration,
                DEFAULT_WAVEFORM_BINS,
            ) {
                Ok(wf) => {
                    let rgba = render_waveform_rgba(
                        &wf.peaks,
                        DEFAULT_WAVEFORM_STRIP_WIDTH,
                        DEFAULT_WAVEFORM_STRIP_HEIGHT,
                        [16, 185, 129],
                        [113, 113, 122],
                    );
                    TimelineCacheResult {
                        key: key.clone(),
                        width: DEFAULT_WAVEFORM_STRIP_WIDTH,
                        height: DEFAULT_WAVEFORM_STRIP_HEIGHT,
                        rgba: Arc::from(rgba.into_boxed_slice()),
                        from_disk_cache: wf.from_cache,
                        failed: false,
                    }
                }
                Err(_) => TimelineCacheResult {
                    key: key.clone(),
                    width: 0,
                    height: 0,
                    rgba: Arc::from([]),
                    from_disk_cache: false,
                    failed: true,
                },
            }
        }
    }
}

/// In-memory index of clip thumbnail RGBA strips and audio waveform strips for the active timed
/// Composition, backed by `<project>/.zonda/cache/`.
#[derive(Clone, Debug, Default)]
pub struct TimelineMediaCache {
    pub filmstrips: HashMap<String, CachedFilmstrip>,
    pub waveforms: HashMap<String, CachedWaveform>,
}

/// Resolves and ensures `<project>/.zonda/cache/<subdir>` exists strictly inside the canonical
/// project directory, rejecting `..` traversal and symlink escapes.
pub fn ensure_project_cache_subdir(
    project_dir: &Path,
    subdir: &str,
) -> Result<PathBuf, TimelineCacheError> {
    validate_no_traversal(project_dir)?;
    if subdir.is_empty()
        || subdir.contains('/')
        || subdir.contains('\\')
        || subdir == "."
        || subdir == ".."
    {
        return Err(TimelineCacheError::InvalidParam {
            field: "subdir",
            reason: "cache subdirectory must be a single safe path segment",
        });
    }

    let canonical_root = fs::canonicalize(project_dir).map_err(|source| TimelineCacheError::Io {
        path: project_dir.to_path_buf(),
        source,
    })?;
    if !canonical_root.is_dir() {
        return Err(TimelineCacheError::Doc(DocError::NotADirectory {
            path: canonical_root,
        }));
    }

    let zonda_dir = ensure_child_dir_within_root(&canonical_root, &canonical_root, INTERNALS_DIR_NAME)?;
    let cache_dir = ensure_child_dir_within_root(&canonical_root, &zonda_dir, CACHE_DIR_NAME)?;
    let leaf_dir = ensure_child_dir_within_root(&canonical_root, &cache_dir, subdir)?;
    Ok(leaf_dir)
}

fn ensure_child_dir_within_root(
    canonical_root: &Path,
    parent_dir: &Path,
    child_name: &str,
) -> Result<PathBuf, TimelineCacheError> {
    let candidate = parent_dir.join(child_name);
    if let Ok(meta) = fs::symlink_metadata(&candidate) {
        if meta.file_type().is_symlink() {
            return Err(TimelineCacheError::Doc(DocError::PathTraversal {
                path: candidate,
            }));
        }
        if !meta.is_dir() {
            return Err(TimelineCacheError::Doc(DocError::NotADirectory {
                path: candidate,
            }));
        }
    } else {
        fs::create_dir(&candidate).map_err(|source| TimelineCacheError::Io {
            path: candidate.clone(),
            source,
        })?;
    }

    let canonical = fs::canonicalize(&candidate).map_err(|source| TimelineCacheError::Io {
        path: candidate.clone(),
        source,
    })?;
    if !canonical.starts_with(canonical_root) {
        return Err(TimelineCacheError::Doc(DocError::PathTraversal {
            path: canonical,
        }));
    }
    Ok(canonical)
}

fn safe_sha_prefix(sha256: &str) -> Result<String, TimelineCacheError> {
    let prefix: String = sha256
        .chars()
        .take(16)
        .filter(|c| c.is_ascii_hexdigit())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if prefix.len() < 8 {
        return Err(TimelineCacheError::InvalidParam {
            field: "media.sha256",
            reason: "media sha256 digest must contain at least 8 hex characters",
        });
    }
    Ok(prefix)
}

fn write_file_atomic_in_dir(
    dir: &Path,
    file_name: &str,
    bytes: &[u8],
) -> Result<PathBuf, TimelineCacheError> {
    let target = dir.join(file_name);
    if let Ok(meta) = fs::symlink_metadata(&target)
        && meta.file_type().is_symlink()
    {
        return Err(TimelineCacheError::Doc(DocError::PathTraversal {
            path: target,
        }));
    }

    let seq = CACHE_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(".{file_name}.{}.{seq}.tmp", std::process::id());
    let tmp_path = dir.join(tmp_name);

    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp_path)
        .map_err(|source| TimelineCacheError::Io {
            path: tmp_path.clone(),
            source,
        })?;
    if let Err(source) = file.write_all(bytes) {
        let _ = fs::remove_file(&tmp_path);
        return Err(TimelineCacheError::Io {
            path: tmp_path,
            source,
        });
    }
    if let Err(source) = file.sync_all() {
        let _ = fs::remove_file(&tmp_path);
        return Err(TimelineCacheError::Io {
            path: tmp_path,
            source,
        });
    }
    drop(file);

    if let Err(source) = fs::rename(&tmp_path, &target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(TimelineCacheError::Io {
            path: target,
            source,
        });
    }
    Ok(target)
}

/// Loads or generates a deterministic filmstrip PNG thumbnail cache under
/// `<project>/.zonda/cache/thumbnails/` for a video clip without mutating source media.
#[allow(clippy::too_many_arguments)]
pub fn load_or_generate_video_filmstrip(
    project_dir: &Path,
    project: &Project,
    media_id: &str,
    source_in: Ticks,
    source_duration: Ticks,
    tile_count: u32,
    tile_width: u32,
    tile_height: u32,
) -> Result<CachedFilmstrip, TimelineCacheError> {
    let Some(media) = project.media.get(media_id) else {
        return Err(TimelineCacheError::Doc(DocError::MissingReference {
            kind: "smart_media",
            id: media_id.to_string(),
        }));
    };
    load_or_generate_video_filmstrip_for_media(
        project_dir,
        media,
        source_in,
        source_duration,
        tile_count,
        tile_width,
        tile_height,
    )
}

#[allow(clippy::too_many_arguments)]
fn load_or_generate_video_filmstrip_for_media(
    project_dir: &Path,
    media: &SmartMedia,
    source_in: Ticks,
    source_duration: Ticks,
    tile_count: u32,
    tile_width: u32,
    tile_height: u32,
) -> Result<CachedFilmstrip, TimelineCacheError> {
    if tile_count == 0 || tile_count > 32 || tile_width == 0 || tile_height == 0 {
        return Err(TimelineCacheError::InvalidParam {
            field: "filmstrip_dimensions",
            reason: "filmstrip tile count and dimensions must be positive and bounded",
        });
    }
    if source_in < Ticks::ZERO || source_duration <= Ticks::ZERO {
        return Err(TimelineCacheError::InvalidParam {
            field: "source_range",
            reason: "filmstrip source_in must be non-negative and source_duration positive",
        });
    }
    if media.kind != MediaKind::Video {
        return Err(TimelineCacheError::InvalidParam {
            field: "media.kind",
            reason: "video filmstrip cache requires video SmartMedia",
        });
    }

    let total_w = tile_width
        .checked_mul(tile_count)
        .ok_or(TimelineCacheError::InvalidParam {
            field: "tile_width",
            reason: "filmstrip total width overflow",
        })?;
    let thumbs_dir = ensure_project_cache_subdir(project_dir, THUMBNAILS_DIR_NAME)?;
    let sha_prefix = safe_sha_prefix(&media.sha256)?;
    // `v2`: tiles drawn before keep the coded orientation and stretch the picture.
    let file_name = format!(
        "filmstrip_v2_{sha_prefix}_{}x{}x{}_{}_{}.png",
        tile_count,
        tile_width,
        tile_height,
        source_in.as_i64(),
        source_duration.as_i64()
    );

    // Check existing cache hit (bounded read + symlink check).
    if let Some(existing_path) = verify_existing_child_within_root(&thumbs_dir, &file_name)?
        && existing_path.is_file()
        && let Ok(bytes) = read_bounded_file(
            &existing_path,
            ParseLimits {
                max_bytes: MAX_THUMBNAIL_PNG_BYTES,
                max_depth: 1,
            },
        )
        && let Ok(decoded) = decode_png_bytes(&bytes)
        && decoded.width == total_w
        && decoded.height == tile_height
    {
        return Ok(CachedFilmstrip {
            cache_path: existing_path,
            width: total_w,
            height: tile_height,
            rgba: Arc::from(decoded.pixels.into_boxed_slice()),
            from_cache: true,
        });
    }

    // Cache miss or corrupted cache file: decode read-only via zonda-media.
    let source_path = resolve_smart_media_path(project_dir, media)?;
    let mut session = VideoDecoderSession::open(&source_path)?;

    let mut strip_pixels = vec![0u8; (total_w as usize) * (tile_height as usize) * 4];
    for tile_idx in 0..tile_count {
        let num = i128::from(source_duration.as_i64())
            .saturating_mul(i128::from(tile_idx).saturating_mul(2).saturating_add(1));
        let den = i128::from(tile_count).saturating_mul(2);
        let offset_ticks = (num / den) as i64;
        let sample_ts = Ticks::new(source_in.as_i64().saturating_add(offset_ticks).max(0));
        let frame = session.decode_at(sample_ts)?;
        blit_yuv420p_tile_into_strip(
            &frame,
            &mut strip_pixels,
            total_w,
            tile_idx * tile_width,
            tile_width,
            tile_height,
        );
    }

    let img_buf = RgbaImageBuffer::new(total_w, tile_height, strip_pixels.clone())?;
    let png_bytes = encode_png_bytes(&img_buf)?;
    let cache_path = write_file_atomic_in_dir(&thumbs_dir, &file_name, &png_bytes)?;

    Ok(CachedFilmstrip {
        cache_path,
        width: total_w,
        height: tile_height,
        rgba: Arc::from(strip_pixels.into_boxed_slice()),
        from_cache: false,
    })
}

/// Loads or generates a compact thumbnail PNG under `<project>/.zonda/cache/thumbnails/` for an
/// overlay image clip without mutating source media.
pub fn load_or_generate_image_thumbnail(
    project_dir: &Path,
    project: &Project,
    media_id: &str,
    thumb_width: u32,
    thumb_height: u32,
) -> Result<CachedFilmstrip, TimelineCacheError> {
    let Some(media) = project.media.get(media_id) else {
        return Err(TimelineCacheError::Doc(DocError::MissingReference {
            kind: "smart_media",
            id: media_id.to_string(),
        }));
    };
    load_or_generate_image_thumbnail_for_media(project_dir, media, thumb_width, thumb_height)
}

fn load_or_generate_image_thumbnail_for_media(
    project_dir: &Path,
    media: &SmartMedia,
    thumb_width: u32,
    thumb_height: u32,
) -> Result<CachedFilmstrip, TimelineCacheError> {
    if thumb_width == 0 || thumb_height == 0 || thumb_width > 512 || thumb_height > 512 {
        return Err(TimelineCacheError::InvalidParam {
            field: "thumbnail_dimensions",
            reason: "thumbnail dimensions must be positive and bounded",
        });
    }
    if media.kind != MediaKind::Image {
        return Err(TimelineCacheError::InvalidParam {
            field: "media.kind",
            reason: "image thumbnail cache requires image SmartMedia",
        });
    }

    let thumbs_dir = ensure_project_cache_subdir(project_dir, THUMBNAILS_DIR_NAME)?;
    let sha_prefix = safe_sha_prefix(&media.sha256)?;
    let file_name = format!("overlay_{sha_prefix}_{thumb_width}x{thumb_height}.png");

    if let Some(existing_path) = verify_existing_child_within_root(&thumbs_dir, &file_name)?
        && existing_path.is_file()
        && let Ok(bytes) = read_bounded_file(
            &existing_path,
            ParseLimits {
                max_bytes: MAX_THUMBNAIL_PNG_BYTES,
                max_depth: 1,
            },
        )
        && let Ok(decoded) = decode_png_bytes(&bytes)
        && decoded.width == thumb_width
        && decoded.height == thumb_height
    {
        return Ok(CachedFilmstrip {
            cache_path: existing_path,
            width: thumb_width,
            height: thumb_height,
            rgba: Arc::from(decoded.pixels.into_boxed_slice()),
            from_cache: true,
        });
    }

    let source_path = resolve_smart_media_path(project_dir, media)?;
    let raw_bytes = read_bounded_file(
        &source_path,
        ParseLimits {
            max_bytes: MAX_OVERLAY_IMAGE_BYTES,
            max_depth: 1,
        },
    )?;
    let src_img = decode_png_bytes(&raw_bytes)?;
    let resized = downsample_rgba_nearest(&src_img, thumb_width, thumb_height);
    let img_buf = RgbaImageBuffer::new(thumb_width, thumb_height, resized.clone())?;
    let png_bytes = encode_png_bytes(&img_buf)?;
    let cache_path = write_file_atomic_in_dir(&thumbs_dir, &file_name, &png_bytes)?;

    Ok(CachedFilmstrip {
        cache_path,
        width: thumb_width,
        height: thumb_height,
        rgba: Arc::from(resized.into_boxed_slice()),
        from_cache: false,
    })
}

/// Loads or generates an audio waveform peak summary JSON file under
/// `<project>/.zonda/cache/waveforms/` using windowed audio decoding for `[source_in, source_in + source_duration)`
/// without mutating source media.
pub fn load_or_generate_waveform_peaks(
    project_dir: &Path,
    project: &Project,
    media_id: &str,
    source_in: Ticks,
    source_duration: Ticks,
    bin_count: usize,
) -> Result<CachedWaveform, TimelineCacheError> {
    let Some(media) = project.media.get(media_id) else {
        return Err(TimelineCacheError::Doc(DocError::MissingReference {
            kind: "smart_media",
            id: media_id.to_string(),
        }));
    };
    load_or_generate_waveform_peaks_for_media(
        project_dir,
        media,
        source_in,
        source_duration,
        bin_count,
    )
}

fn load_or_generate_waveform_peaks_for_media(
    project_dir: &Path,
    media: &SmartMedia,
    source_in: Ticks,
    source_duration: Ticks,
    bin_count: usize,
) -> Result<CachedWaveform, TimelineCacheError> {
    if bin_count == 0 || bin_count > MAX_WAVEFORM_BINS {
        return Err(TimelineCacheError::InvalidParam {
            field: "bin_count",
            reason: "waveform bin_count must be between 1 and MAX_WAVEFORM_BINS",
        });
    }
    if source_in < Ticks::ZERO || source_duration <= Ticks::ZERO {
        return Err(TimelineCacheError::InvalidParam {
            field: "source_range",
            reason: "waveform source_in must be non-negative and source_duration positive",
        });
    }
    if !matches!(media.kind, MediaKind::Audio | MediaKind::Video) {
        return Err(TimelineCacheError::InvalidParam {
            field: "media.kind",
            reason: "waveform cache requires audio or video SmartMedia",
        });
    }

    let waveforms_dir = ensure_project_cache_subdir(project_dir, WAVEFORMS_DIR_NAME)?;
    let sha_prefix = safe_sha_prefix(&media.sha256)?;
    let file_name = format!(
        "peaks_{sha_prefix}_{}_{}_{}.json",
        source_in.as_i64(),
        source_duration.as_i64(),
        bin_count
    );

    // Check existing cache hit (bounded + depth-checked JSON).
    if let Some(existing_path) = verify_existing_child_within_root(&waveforms_dir, &file_name)?
        && existing_path.is_file()
        && let Ok(bytes) = read_bounded_file(
            &existing_path,
            ParseLimits {
                max_bytes: MAX_WAVEFORM_JSON_BYTES,
                max_depth: MAX_WAVEFORM_JSON_DEPTH,
            },
        )
        && validate_json_depth(&bytes, MAX_WAVEFORM_JSON_DEPTH).is_ok()
        && let Ok(parsed) = serde_json::from_slice::<WaveformPeakCache>(&bytes)
        && parsed.schema_version == WAVEFORM_CACHE_SCHEMA_VERSION
        && parsed.media_sha256 == media.sha256
        && parsed.bin_count == bin_count
        && parsed.peaks.len() == bin_count
        && parsed
            .peaks
            .iter()
            .all(|v| v.is_finite() && (0.0..=1.0).contains(v))
    {
        return Ok(CachedWaveform {
            cache_path: existing_path,
            peaks: parsed.peaks,
            from_cache: true,
        });
    }

    // Cache miss or corrupted file: decode only the clip's [source_in, source_in + source_duration)
    // audio window read-only via zonda-media (avoiding decoding full multi-minute files).
    let source_path = resolve_smart_media_path(project_dir, media)?;
    let pcm = decode_audio_pcm_range_48k_stereo(&source_path, source_in, source_duration)?;
    let peaks = compute_waveform_peaks(&pcm.samples, bin_count);

    let payload = WaveformPeakCache {
        schema_version: WAVEFORM_CACHE_SCHEMA_VERSION,
        media_sha256: media.sha256.clone(),
        source_in_ticks: source_in.as_i64(),
        source_duration_ticks: source_duration.as_i64(),
        bin_count,
        peaks: peaks.clone(),
    };
    let mut json_bytes = serde_json::to_vec_pretty(&payload).map_err(|err| {
        TimelineCacheError::Io {
            path: waveforms_dir.join(&file_name),
            source: std::io::Error::other(err.to_string()),
        }
    })?;
    json_bytes.push(b'\n');

    let cache_path = write_file_atomic_in_dir(&waveforms_dir, &file_name, &json_bytes)?;
    Ok(CachedWaveform {
        cache_path,
        peaks,
        from_cache: false,
    })
}

/// Computes normalized peak amplitudes in `[0.0, 1.0]` across `bin_count` bins from interleaved
/// stereo `f32` PCM samples.
pub fn compute_waveform_peaks(interleaved_stereo: &[f32], bin_count: usize) -> Vec<f32> {
    if bin_count == 0 {
        return Vec::new();
    }
    let frame_count = interleaved_stereo.len() / 2;
    if frame_count == 0 {
        return vec![0.0; bin_count];
    }

    let mut peaks = vec![0.0_f32; bin_count];
    for (bin_idx, slot) in peaks.iter_mut().enumerate() {
        let start_frame = (bin_idx.saturating_mul(frame_count)) / bin_count;
        let end_frame = ((bin_idx.saturating_add(1)).saturating_mul(frame_count)) / bin_count;
        let end_frame = end_frame.max(start_frame.saturating_add(1)).min(frame_count);

        let mut peak = 0.0_f32;
        let start_sample = start_frame.saturating_mul(2);
        let end_sample = end_frame.saturating_mul(2).min(interleaved_stereo.len());
        if let Some(slice) = interleaved_stereo.get(start_sample..end_sample) {
            for &sample in slice {
                if sample.is_finite() {
                    let abs = sample.abs().clamp(0.0, 1.0);
                    if abs > peak {
                        peak = abs;
                    }
                }
            }
        }
        *slot = (peak * 10_000.0).round() / 10_000.0;
    }
    peaks
}

/// Renders a normalized waveform peak slice into a crisp RGBA8 bar strip (`width x height`)
/// ready for GPU texture upload (1 single quad instead of N layout nodes).
pub fn render_waveform_rgba(
    peaks: &[f32],
    width: u32,
    height: u32,
    bar_rgb: [u8; 3],
    centerline_rgb: [u8; 3],
) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    let mut pixels = vec![0u8; w.saturating_mul(h).saturating_mul(4)];
    if w == 0 || h == 0 || peaks.is_empty() {
        return pixels;
    }

    let mid_y = h / 2;
    // Subtle center baseline
    for x in 0..w {
        let idx = (mid_y.saturating_mul(w).saturating_add(x)).saturating_mul(4);
        if let Some(dst) = pixels.get_mut(idx..idx + 4) {
            dst.copy_from_slice(&[centerline_rgb[0], centerline_rgb[1], centerline_rgb[2], 72]);
        }
    }

    let bin_count = peaks.len();
    let max_half_h = (h / 2).saturating_sub(1).max(1) as f32;
    for (bin_idx, &peak) in peaks.iter().enumerate() {
        let x0 = (bin_idx.saturating_mul(w)) / bin_count;
        let x1 = ((bin_idx.saturating_add(1)).saturating_mul(w)) / bin_count;
        let bar_w = x1.saturating_sub(x0);
        let draw_x1 = if bar_w >= 3 {
            x1.saturating_sub(1)
        } else {
            x1.max(x0.saturating_add(1)).min(w)
        };
        let amp = if peak.is_finite() {
            peak.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let half_px = ((amp * max_half_h).round() as usize).max(1);
        let y0 = mid_y.saturating_sub(half_px);
        let y1 = mid_y.saturating_add(half_px).min(h.saturating_sub(1));

        for y in y0..=y1 {
            for x in x0..draw_x1 {
                let idx = (y.saturating_mul(w).saturating_add(x)).saturating_mul(4);
                if let Some(dst) = pixels.get_mut(idx..idx + 4) {
                    dst.copy_from_slice(&[bar_rgb[0], bar_rgb[1], bar_rgb[2], 220]);
                }
            }
        }
    }

    pixels
}

/// Populates filmstrip thumbnails and waveform peak caches under `<project>/.zonda/cache/` for all
/// video, overlay, and audio clips in `composition_id`. Errors on individual unreadable media are
/// skipped gracefully so the Timeline remains responsive.
pub fn warm_timeline_media_cache(
    project_dir: &Path,
    project: &Project,
    composition_id: &str,
) -> TimelineMediaCache {
    let mut cache = TimelineMediaCache::default();
    let Some(timeline) = crate::timeline::get_timed_timeline(project, composition_id) else {
        return cache;
    };

    for track in &timeline.tracks {
        for clip in &track.clips {
            let source_dur = scaled_source_duration(clip.duration, clip.playback_rate);
            match track.kind {
                zonda_doc::TrackKind::Video => {
                    if let Ok(strip) = load_or_generate_video_filmstrip(
                        project_dir,
                        project,
                        &clip.media_id,
                        clip.source_in,
                        source_dur,
                        DEFAULT_FILMSTRIP_TILES,
                        DEFAULT_THUMB_TILE_WIDTH,
                        DEFAULT_THUMB_TILE_HEIGHT,
                    ) {
                        cache.filmstrips.insert(clip.id.clone(), strip);
                    }
                }
                zonda_doc::TrackKind::Overlay => {
                    if let Ok(thumb) = load_or_generate_image_thumbnail(
                        project_dir,
                        project,
                        &clip.media_id,
                        DEFAULT_THUMB_TILE_WIDTH,
                        DEFAULT_THUMB_TILE_HEIGHT,
                    ) {
                        cache.filmstrips.insert(clip.id.clone(), thumb);
                    }
                }
                zonda_doc::TrackKind::Caption => {}
            }
        }
    }

    for audio_track in project.audio_tracks(composition_id) {
        for clip in &audio_track.clips {
            let source_dur = scaled_source_duration(clip.duration, clip.playback_rate);
            if let Ok(wf) = load_or_generate_waveform_peaks(
                project_dir,
                project,
                &clip.media_id,
                clip.source_in,
                source_dur,
                DEFAULT_WAVEFORM_BINS,
            ) {
                cache.waveforms.insert(clip.id.clone(), wf);
            }
        }
    }

    cache
}

fn scaled_source_duration(duration: Ticks, rate: Rational) -> Ticks {
    duration
        .checked_mul_rational(rate)
        .ok()
        .filter(|t| *t > Ticks::ZERO)
        .unwrap_or(duration.max(Ticks::new(1)))
}

fn downsample_rgba_nearest(src: &RgbaImageBuffer, dst_w: u32, dst_h: u32) -> Vec<u8> {
    let sw = src.width.max(1) as usize;
    let sh = src.height.max(1) as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    let src_px = src.pixels.as_slice();
    let mut out = vec![0u8; dw.saturating_mul(dh).saturating_mul(4)];
    for dy in 0..dh {
        let sy = (dy.saturating_mul(sh)) / dh;
        for dx in 0..dw {
            let sx = (dx.saturating_mul(sw)) / dw;
            let s_idx = (sy.saturating_mul(sw).saturating_add(sx)).saturating_mul(4);
            let d_idx = (dy.saturating_mul(dw).saturating_add(dx)).saturating_mul(4);
            if let (Some(src_slice), Some(dst_slice)) =
                (src_px.get(s_idx..s_idx + 4), out.get_mut(d_idx..d_idx + 4))
            {
                dst_slice.copy_from_slice(src_slice);
            }
        }
    }
    out
}

/// Draws `frame` into one tile of the strip, scaled to fill it. What does not fit the shape of the
/// tile is cut off evenly on both sides.
fn blit_yuv420p_tile_into_strip(
    frame: &VideoFrame,
    strip_rgba: &mut [u8],
    strip_w: u32,
    tile_x_offset: u32,
    tile_w: u32,
    tile_h: u32,
) {
    let fw = frame.width.max(1) as usize;
    let fh = frame.height.max(1) as usize;
    let tw = tile_w as usize;
    let th = tile_h as usize;
    let sw = strip_w as usize;
    let x_off = tile_x_offset as usize;
    let crop_w = (fh.saturating_mul(tw) / th.max(1)).clamp(1, fw);
    let crop_h = (fw.saturating_mul(th) / tw.max(1)).clamp(1, fh);
    let crop_x = (fw - crop_w) / 2;
    let crop_y = (fh - crop_h) / 2;
    let y_stride = frame.y_stride as usize;
    let uv_stride = frame.uv_stride as usize;

    let (kr, kb) = match frame.color_space {
        ColorSpace::Bt709 => (0.2126_f32, 0.0722_f32),
        ColorSpace::Bt601 => (0.299_f32, 0.114_f32),
    };
    let kg = 1.0 - kr - kb;

    for ty in 0..th {
        let sy = crop_y + ty.saturating_mul(crop_h) / th;
        let uv_y = sy / 2;
        for tx in 0..tw {
            let sx = crop_x + tx.saturating_mul(crop_w) / tw;
            let uv_x = sx / 2;
            let y_val = frame
                .y_plane
                .get(sy.saturating_mul(y_stride).saturating_add(sx))
                .copied()
                .unwrap_or(16);
            let u_val = frame
                .u_plane
                .get(uv_y.saturating_mul(uv_stride).saturating_add(uv_x))
                .copied()
                .unwrap_or(128);
            let v_val = frame
                .v_plane
                .get(uv_y.saturating_mul(uv_stride).saturating_add(uv_x))
                .copied()
                .unwrap_or(128);

            let (y_norm, cb, cr) = match frame.color_range {
                ColorRange::Limited => (
                    ((f32::from(y_val) - 16.0) / 219.0).clamp(0.0, 1.0),
                    (f32::from(u_val) - 128.0) / 224.0,
                    (f32::from(v_val) - 128.0) / 224.0,
                ),
                ColorRange::Full => (
                    (f32::from(y_val) / 255.0).clamp(0.0, 1.0),
                    (f32::from(u_val) - 128.0) / 255.0,
                    (f32::from(v_val) - 128.0) / 255.0,
                ),
            };

            let r = (y_norm + 2.0 * (1.0 - kr) * cr).clamp(0.0, 1.0);
            let b = (y_norm + 2.0 * (1.0 - kb) * cb).clamp(0.0, 1.0);
            let g = (y_norm - 2.0 * (kb * (1.0 - kb) / kg) * cb - 2.0 * (kr * (1.0 - kr) / kg) * cr)
                .clamp(0.0, 1.0);

            let dst_idx = (ty.saturating_mul(sw).saturating_add(x_off + tx)).saturating_mul(4);
            if let Some(dst) = strip_rgba.get_mut(dst_idx..dst_idx + 4) {
                dst.copy_from_slice(&[
                    (r * 255.0).round() as u8,
                    (g * 255.0).round() as u8,
                    (b * 255.0).round() as u8,
                    255,
                ]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_waveform_peaks_bounds_non_finite_and_handles_empty() {
        assert_eq!(compute_waveform_peaks(&[], 8), vec![0.0; 8]);
        let pcm = vec![0.2, -0.5, f32::NAN, 1.8, -0.25, 0.1, 0.0, -0.75];
        let peaks = compute_waveform_peaks(&pcm, 2);
        assert_eq!(peaks.len(), 2);
        assert!((peaks[0] - 1.0).abs() < 1e-4);
        assert!((peaks[1] - 0.75).abs() < 1e-4);
    }

    #[test]
    fn filmstrip_tiles_crop_the_frame_instead_of_stretching_it() {
        // White only in the centred part that has the shape of the tile.
        let frame = |width: u32, height: u32, white: fn(usize, usize) -> bool| {
            let (w, h) = (width as usize, height as usize);
            let mut frame = VideoFrame::empty();
            frame.width = width;
            frame.height = height;
            frame.y_stride = width;
            frame.uv_stride = width / 2;
            frame.y_plane = (0..w * h)
                .map(|at| if white(at % w, at / w) { 235 } else { 16 })
                .collect();
            frame.u_plane = vec![128; w * h / 4];
            frame.v_plane = vec![128; w * h / 4];
            frame
        };
        for (label, frame) in [
            ("portrait", frame(16, 64, |_, y| (28..36).contains(&y))),
            ("wide", frame(64, 8, |x, _| (24..40).contains(&x))),
        ] {
            let mut strip = vec![0u8; 32 * 8 * 4];
            blit_yuv420p_tile_into_strip(&frame, &mut strip, 32, 16, 16, 8);
            for (at, pixel) in strip.as_chunks::<4>().0.iter().enumerate() {
                let expected = if at % 32 < 16 { [0; 4] } else { [255; 4] };
                assert_eq!(*pixel, expected, "{label}: pixel {at}");
            }
        }
    }

    #[test]
    fn render_waveform_rgba_produces_expected_dimensions_and_non_empty_bars() {
        let peaks = vec![0.2, 0.8, 0.5, 1.0];
        let rgba = render_waveform_rgba(&peaks, 64, 20, [16, 185, 129], [100, 100, 110]);
        assert_eq!(rgba.len(), 64 * 20 * 4);
        let non_zero_alpha = rgba.as_chunks::<4>().0.iter().filter(|px| px[3] > 0).count();
        assert!(non_zero_alpha > 64);
    }
}
