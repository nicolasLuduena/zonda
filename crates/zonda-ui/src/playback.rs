use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use zonda_doc::{
    CompositionKind, EvaluatedFrame, EvaluatedVideoLayer, Project, eval, resolve_smart_media_path,
};
use zonda_media::{AsyncVideoDecoder, FrameHandoff, WakeupCallback};
use zonda_render::yuv_layer_cache_key;
use zonda_time::{FrameRate, TICKS_PER_SECOND, Ticks};

const HEADLESS_DECODE_SETTLE_TIMEOUT: Duration = Duration::from_secs(3);

/// Monotonic observable counter tracking every `view()` rebuild in `zonda-ui` (M-7).
///
/// Exposed both directly to unit/integration tests and inside Rune's `--tree` JSON output via
/// [`Self::format_tree_marker`] (`view_rebuilds=<N>`) so headless playback tests verify zero
/// `view()` rebuilds across consecutive 120Hz playback frames.
#[derive(Clone, Debug)]
pub struct ViewRebuildCounter {
    count: Arc<AtomicU64>,
}

impl Default for ViewRebuildCounter {
    fn default() -> Self {
        Self::new()
    }
}

impl ViewRebuildCounter {
    pub fn new() -> Self {
        Self {
            count: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Increments the monotonic rebuild counter and returns the new total.
    pub fn record_rebuild(&self) -> u64 {
        self.count
            .fetch_add(1, Ordering::SeqCst)
            .saturating_add(1)
    }

    /// Returns the total number of `view()` rebuilds observed so far.
    pub fn count(&self) -> u64 {
        self.count.load(Ordering::SeqCst)
    }

    /// Formats the deterministic `--tree` JSON marker (`view_rebuilds=<N>`).
    pub fn format_tree_marker(count: u64) -> String {
        format!("view_rebuilds={count}")
    }

    /// Parses the monotonic rebuild count from a `--tree` JSON element `description` field.
    pub fn parse_tree_marker(marker: &str) -> Option<u64> {
        let rest = marker.strip_prefix("view_rebuilds=")?;
        rest.trim().parse::<u64>().ok()
    }
}

/// Snapshot of lock-free planar `YUV420P` GPU upload telemetry recorded by [`crate::viewport::ViewportCompositor`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VideoUploadStats {
    pub uploaded_seq: u64,
    pub gpu_upload_count: u64,
    pub skipped_upload_ticks: u64,
    pub last_pts: Ticks,
    pub last_width: u32,
    pub last_height: u32,
}

/// Lock-free atomic telemetry shared between [`crate::viewport::ViewportCompositor`] and
/// [`VideoPlaybackController`] so HUD updates and tests observe exact GPU uploads and skipped
/// 120Hz ticks without locking on the render hot path.
#[derive(Debug, Default)]
pub struct VideoUploadTelemetry {
    uploaded_seq: AtomicU64,
    gpu_upload_count: AtomicU64,
    skipped_upload_ticks: AtomicU64,
    last_pts_ticks: AtomicI64,
    last_width: AtomicU32,
    last_height: AtomicU32,
}

impl VideoUploadTelemetry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record_upload(&self, seq: u64, pts: Ticks, width: u32, height: u32) {
        self.uploaded_seq.store(seq, Ordering::SeqCst);
        self.gpu_upload_count.fetch_add(1, Ordering::SeqCst);
        self.last_pts_ticks.store(pts.as_i64(), Ordering::SeqCst);
        self.last_width.store(width, Ordering::SeqCst);
        self.last_height.store(height, Ordering::SeqCst);
    }

    pub fn record_skipped_tick(&self) {
        self.skipped_upload_ticks.fetch_add(1, Ordering::SeqCst);
    }

    pub fn snapshot(&self) -> VideoUploadStats {
        VideoUploadStats {
            uploaded_seq: self.uploaded_seq.load(Ordering::SeqCst),
            gpu_upload_count: self.gpu_upload_count.load(Ordering::SeqCst),
            skipped_upload_ticks: self.skipped_upload_ticks.load(Ordering::SeqCst),
            last_pts: Ticks::new(self.last_pts_ticks.load(Ordering::SeqCst)),
            last_width: self.last_width.load(Ordering::SeqCst),
            last_height: self.last_height.load(Ordering::SeqCst),
        }
    }
}

/// Shared slot holding an opaque UI wakeup callback (`Box<dyn Fn() + Send + Sync>`).
///
/// `zonda-ui`'s shell populates this slot from its UI waker inside `setup()`, while `zonda-media`
/// receives only a plain `WakeupCallback` closure with zero UI framework imports (ADR-0001).
#[derive(Clone, Default)]
pub struct WakeupSlot {
    callback: Arc<Mutex<Option<WakeupCallback>>>,
}

impl WakeupSlot {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&self, wakeup: WakeupCallback) {
        let mut guard = self
            .callback
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = Some(wakeup);
    }

    pub fn wake(&self) {
        let guard = self
            .callback
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(cb) = guard.as_ref() {
            cb();
        }
    }

    /// Produces an opaque [`WakeupCallback`] suitable for [`AsyncVideoDecoder::open`].
    pub fn decoder_callback(&self) -> WakeupCallback {
        let slot = self.clone();
        Box::new(move || slot.wake())
    }
}

/// Summary metadata for an active timed [`zonda_doc::Composition`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimedCompositionMeta {
    pub composition_id: String,
    pub composition_name: String,
    pub canvas_width: u32,
    pub canvas_height: u32,
    pub frame_rate: FrameRate,
    pub duration: Ticks,
}

/// Resolves the active timed [`zonda_doc::Composition`] from `project` if one is active.
///
/// Priority mirrors [`crate::viewport::resolve_active_static_composition`]:
/// 1. `selected_deliverable_id`'s composition (if present and timed)
/// 2. `selected_composition_id` (if present and timed)
/// 3. First deliverable's composition (if present and timed)
/// 4. First composition in `project.compositions` (if timed)
///
/// Returns `None` if the resolved composition is static or the project has no compositions.
pub fn resolve_active_timed_composition(
    project: &Project,
    selected_deliverable_id: Option<&str>,
    selected_composition_id: Option<&str>,
) -> Option<TimedCompositionMeta> {
    let comp_id = selected_deliverable_id
        .and_then(|deliv_id| project.deliverables.get(deliv_id))
        .map(|deliv| deliv.composition_id.as_str())
        .or_else(|| {
            selected_composition_id.filter(|cid| project.compositions.contains_key(*cid))
        })
        .or_else(|| {
            project
                .deliverables
                .values()
                .next()
                .map(|deliv| deliv.composition_id.as_str())
        })
        .or_else(|| project.compositions.keys().next().map(String::as_str))?;

    let comp = project.compositions.get(comp_id)?;
    match &comp.body {
        CompositionKind::Timed { timeline } => Some(TimedCompositionMeta {
            composition_id: comp.id.clone(),
            composition_name: comp.name.clone(),
            canvas_width: timeline.width,
            canvas_height: timeline.height,
            frame_rate: timeline.frame_rate,
            duration: timeline.duration,
        }),
        CompositionKind::Static { pages: _ } => None,
    }
}

/// Lightweight handle passed from [`VideoPlaybackController`] to [`crate::viewport::ViewportCompositor`]
/// for non-blocking `FrameHandoff::try_take_newer` planar `R8Unorm` Y/U/V uploads.
#[derive(Clone)]
pub struct VideoStreamSource {
    pub cache_key: String,
    pub stream_generation: u64,
    pub handoff: Arc<FrameHandoff>,
    pub telemetry: Arc<VideoUploadTelemetry>,
}

/// Snapshot of active timed video playback state read by [`crate::viewport::ViewportCompositor`].
#[derive(Clone)]
pub struct ActiveVideoViewportSnapshot {
    pub project_dir: PathBuf,
    pub composition_id: String,
    pub revision: u64,
    pub is_playing: bool,
    pub is_scrubbing: bool,
    pub frame: EvaluatedFrame,
    pub video_source: Option<VideoStreamSource>,
}

/// Formats an exact `zonda_time::Ticks` timestamp as fixed-width tabular `HH:MM:SS.mmm`
/// using integer arithmetic (zero floating-point drift).
pub fn format_timecode(ticks: Ticks) -> String {
    let clamped = ticks.as_i64().max(0) as u128;
    let tps = TICKS_PER_SECOND as u128;
    let total_ms = (clamped.saturating_mul(1000).saturating_add(tps / 2)) / tps;
    let ms = total_ms % 1000;
    let total_secs = total_ms / 1000;
    let secs = total_secs % 60;
    let total_mins = total_secs / 60;
    let mins = total_mins % 60;
    let hours = total_mins / 60;
    format!("{hours:02}:{mins:02}:{secs:02}.{ms:03}")
}

/// Formats an exact [`FrameRate`] concisely for HUD badges (e.g. `"30"`, `"60"`, `"23.98"`).
pub fn format_frame_rate(fps: FrameRate) -> String {
    if fps.den == 1 {
        return fps.num.to_string();
    }
    let val = f64::from(fps.num) / f64::from(fps.den);
    format!("{val:.2}")
}

/// Converts a non-negative `f64` duration in seconds into exact `zonda_time::Ticks`.
pub fn seconds_to_ticks(seconds: f64) -> Ticks {
    if !seconds.is_finite() || seconds <= 0.0 {
        return Ticks::ZERO;
    }
    let max_secs = (i64::MAX / TICKS_PER_SECOND) as f64;
    let clamped = seconds.min(max_secs);
    let raw = (clamped * (TICKS_PER_SECOND as f64)).round();
    Ticks::new(raw.clamp(0.0, i64::MAX as f64) as i64)
}

struct PendingDecoderOpen {
    source_path: PathBuf,
    cache_key: String,
    clip_id: String,
    source_time: Ticks,
    result: Result<AsyncVideoDecoder, String>,
}

/// In-process 120Hz video playback controller wiring `zonda-doc` pure evaluation to
/// `zonda-media`'s async `ffmpeg-next` planar `YUV420P` triple-buffer decoder.
pub struct VideoPlaybackController {
    project_dir: PathBuf,
    meta: TimedCompositionMeta,
    revision: u64,
    playing: bool,
    scrubbing: bool,
    playhead: Ticks,
    play_anchor_t: Option<f64>,
    play_anchor_ticks: Ticks,
    last_seen_t: Option<f64>,
    evaluated_frame: EvaluatedFrame,
    active_cache_key: Option<String>,
    active_source_path: Option<PathBuf>,
    active_clip_id: Option<String>,
    decoder: Option<AsyncVideoDecoder>,
    pending_open: Arc<Mutex<Option<PendingDecoderOpen>>>,
    pending_open_path: Option<PathBuf>,
    deferred_open: Option<(PathBuf, String, String, Ticks)>,
    stream_generation: u64,
    last_requested_source_frame: Option<(String, i64)>,
    telemetry: Arc<VideoUploadTelemetry>,
    wakeup_slot: WakeupSlot,
    headless: bool,
    last_error: Option<String>,
}

impl VideoPlaybackController {
    /// Opens a playback controller for the active timed [`zonda_doc::Composition`], returning `None`
    /// if the resolved composition is static or unavailable.
    #[allow(clippy::too_many_arguments)]
    pub fn open_for_project(
        project_dir: &Path,
        project: &Project,
        revision: u64,
        selected_deliverable_id: Option<&str>,
        selected_composition_id: Option<&str>,
        initial_playhead: Ticks,
        autoplay: bool,
        wakeup_slot: WakeupSlot,
        headless: bool,
    ) -> Option<Self> {
        Self::open_for_project_with_settle(
            project_dir,
            project,
            revision,
            selected_deliverable_id,
            selected_composition_id,
            initial_playhead,
            autoplay,
            wakeup_slot,
            headless,
            headless,
        )
    }

    /// Opens a playback controller while allowing post-startup headless composition switches
    /// (such as Time Travel restores or deliverable switches) to decode the initial frame
    /// asynchronously off the 120Hz UI thread when `settle_initial` is `false`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn open_for_project_with_settle(
        project_dir: &Path,
        project: &Project,
        revision: u64,
        selected_deliverable_id: Option<&str>,
        selected_composition_id: Option<&str>,
        initial_playhead: Ticks,
        autoplay: bool,
        wakeup_slot: WakeupSlot,
        headless: bool,
        settle_initial: bool,
    ) -> Option<Self> {
        let meta = resolve_active_timed_composition(
            project,
            selected_deliverable_id,
            selected_composition_id,
        )?;
        let clamped_playhead = clamp_playhead(initial_playhead, meta.duration);
        let evaluated_frame = eval(project, &meta.composition_id, clamped_playhead).ok()?;

        let mut controller = Self {
            project_dir: project_dir.to_path_buf(),
            meta,
            revision,
            playing: autoplay,
            scrubbing: false,
            playhead: clamped_playhead,
            play_anchor_t: None,
            play_anchor_ticks: clamped_playhead,
            last_seen_t: None,
            evaluated_frame,
            active_cache_key: None,
            active_source_path: None,
            active_clip_id: None,
            decoder: None,
            pending_open: Arc::new(Mutex::new(None)),
            pending_open_path: None,
            deferred_open: None,
            stream_generation: 0,
            last_requested_source_frame: None,
            telemetry: Arc::new(VideoUploadTelemetry::new()),
            wakeup_slot,
            headless,
            last_error: None,
        };
        controller.sync_decoder_for_current_frame_ex(project, true, settle_initial);
        Some(controller)
    }

    /// Synchronizes metadata and re-evaluates the current frame after a read-only mirror update,
    /// preserving playback position and existing decoder handles whenever possible.
    pub fn sync_project(&mut self, project_dir: &Path, project: &Project, revision: u64) -> bool {
        let Some(meta) = resolve_active_timed_composition(
            project,
            None,
            Some(self.meta.composition_id.as_str()),
        ) else {
            return false;
        };
        let revision_changed = self.revision != revision;
        self.project_dir = project_dir.to_path_buf();
        self.meta = meta;
        self.revision = revision;
        self.playhead = clamp_playhead(self.playhead, self.meta.duration);
        if let Ok(frame) = eval(project, &self.meta.composition_id, self.playhead) {
            self.evaluated_frame = frame;
            self.sync_decoder_for_current_frame_ex(project, revision_changed, false);
        }
        true
    }

    pub fn meta(&self) -> &TimedCompositionMeta {
        &self.meta
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn is_playing(&self) -> bool {
        self.playing
    }

    pub fn is_scrubbing(&self) -> bool {
        self.scrubbing
    }

    /// Returns how many stale seek requests were coalesced in `zonda-media`'s `pending_seek` mailbox.
    pub fn coalesced_seek_count(&self) -> u64 {
        self.decoder
            .as_ref()
            .map_or(0, AsyncVideoDecoder::coalesced_seek_count)
    }

    pub fn playhead(&self) -> Ticks {
        self.playhead
    }

    pub fn duration(&self) -> Ticks {
        self.meta.duration
    }

    pub fn frame_rate(&self) -> FrameRate {
        self.meta.frame_rate
    }

    pub fn active_clip_id(&self) -> Option<&str> {
        self.active_clip_id.as_deref()
    }

    pub fn telemetry(&self) -> &Arc<VideoUploadTelemetry> {
        &self.telemetry
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// Returns the normalized playhead progress in `[0.0, 1.0]`.
    pub fn normalized_progress(&self) -> f32 {
        let dur = self.meta.duration.as_i64();
        if dur <= 0 {
            return 0.0;
        }
        let pos = self.playhead.as_i64().clamp(0, dur);
        ((pos as f64) / (dur as f64)).clamp(0.0, 1.0) as f32
    }

    /// Returns the exact 0-based timeline frame index corresponding to the current playhead.
    pub fn current_frame_index(&self) -> u64 {
        self.meta
            .frame_rate
            .ticks_to_frame_floor(self.playhead)
            .ok()
            .and_then(|n| u64::try_from(n).ok())
            .unwrap_or(0)
    }

    /// Starts or resumes playback anchored at the current playhead.
    pub fn play(&mut self) {
        if !self.playing {
            self.playing = true;
            self.play_anchor_t = self.last_seen_t;
            self.play_anchor_ticks = self.playhead;
        }
    }

    /// Pauses playback and freezes the playhead at its exact current tick.
    pub fn pause(&mut self) {
        if self.playing {
            self.playing = false;
            self.play_anchor_t = None;
            self.play_anchor_ticks = self.playhead;
        }
    }

    /// Toggles between playing and paused transport states.
    pub fn toggle_play(&mut self) {
        if self.playing {
            self.pause();
        } else {
            self.play();
        }
    }

    /// Seeks the playhead to `target` ticks (clamped to `[0, duration]`) and requests the exact
    /// video frame from the in-process decoder.
    pub fn seek_to(&mut self, project: &Project, target: Ticks) {
        let clamped = clamp_playhead(target, self.meta.duration);
        self.playhead = clamped;
        self.play_anchor_ticks = clamped;
        self.play_anchor_t = self.last_seen_t;
        if let Ok(frame) = eval(project, &self.meta.composition_id, self.playhead) {
            self.evaluated_frame = frame;
            self.sync_decoder_for_current_frame(project, true);
        }
    }

    /// Seeks the playhead to `target` ticks (clamped to `[0, duration]`) via `zonda-media`'s
    /// coalesced `pending_seek` mailbox without blocking the 120Hz UI thread.
    pub(crate) fn seek_to_nonblocking(&mut self, project: &Project, target: Ticks) {
        self.playing = false;
        self.scrubbing = false;
        let clamped = clamp_playhead(target, self.meta.duration);
        self.playhead = clamped;
        self.play_anchor_ticks = clamped;
        self.play_anchor_t = None;
        if let Ok(frame) = eval(project, &self.meta.composition_id, self.playhead) {
            self.evaluated_frame = frame;
            self.sync_decoder_for_current_frame_ex(project, true, false);
        }
    }

    /// Scrubs the playhead at 120Hz via `zonda-media`'s coalesced `pending_seek` mailbox without
    /// blocking intermediate pointer-move ticks (`settle_headless = false` during drag move;
    /// `settle_headless = true` on drag release so headless snapshots capture the final target frame).
    pub fn scrub_to_coalesced(
        &mut self,
        project: &Project,
        target: Ticks,
        settle_headless: bool,
    ) -> Ticks {
        self.playing = false;
        self.scrubbing = !settle_headless;
        let clamped = clamp_playhead(target, self.meta.duration);
        self.playhead = clamped;
        self.play_anchor_ticks = clamped;
        self.play_anchor_t = None;
        if let Ok(frame) = eval(project, &self.meta.composition_id, self.playhead) {
            self.evaluated_frame = frame;
            self.sync_decoder_for_current_frame_ex(project, true, settle_headless);
        }
        clamped
    }

    /// Scrubs the playhead to a normalized `[0.0, 1.0]` fraction of the Timeline duration.
    pub fn scrub_normalized(
        &mut self,
        project: &Project,
        fraction: f32,
        settle_headless: bool,
    ) -> Ticks {
        let target = crate::timeline::normalized_to_ticks(fraction, self.meta.duration);
        self.scrub_to_coalesced(project, target, settle_headless)
    }

    /// Advances playback from Rune's monotonic simulation/wall clock `t` (seconds).
    ///
    /// Returns `true` when playback is active and playhead/decoder state was stepped.
    /// Does zero work and returns `false` when paused.
    pub fn tick(&mut self, project: &Project, t: f64) -> bool {
        if self.last_seen_t.is_some()
            && let Some((open_path, open_cache_key, open_clip_id, open_source_time)) =
                self.deferred_open.take()
        {
            self.spawn_decoder_open(open_path, open_cache_key, open_clip_id, open_source_time);
        }
        self.poll_pending_decoder_open();
        if !t.is_finite() {
            return false;
        }
        self.last_seen_t = Some(t);
        if !self.playing {
            return false;
        }

        let anchor_t = match self.play_anchor_t {
            Some(prev) => prev,
            None => {
                self.play_anchor_t = Some(t);
                self.play_anchor_ticks = self.playhead;
                t
            }
        };

        let elapsed_secs = (t - anchor_t).max(0.0);
        let elapsed_ticks = seconds_to_ticks(elapsed_secs);
        let raw_ticks = self
            .play_anchor_ticks
            .as_i64()
            .saturating_add(elapsed_ticks.as_i64());

        let dur = self.meta.duration.as_i64();
        let next_playhead = if dur > 0 {
            Ticks::new(raw_ticks.rem_euclid(dur))
        } else {
            Ticks::ZERO
        };

        if next_playhead != self.playhead {
            self.playhead = next_playhead;
            if let Ok(frame) = eval(project, &self.meta.composition_id, self.playhead) {
                self.evaluated_frame = frame;
                self.sync_decoder_for_current_frame(project, false);
            }
        }
        true
    }

    /// Returns a lightweight snapshot consumed by [`crate::viewport::ViewportCompositor::render`].
    pub fn viewport_snapshot(&self) -> ActiveVideoViewportSnapshot {
        let video_source = match (&self.active_cache_key, &self.decoder) {
            (Some(cache_key), Some(decoder)) => Some(VideoStreamSource {
                cache_key: cache_key.clone(),
                stream_generation: self.stream_generation,
                handoff: decoder.handoff(),
                telemetry: Arc::clone(&self.telemetry),
            }),
            _ => None,
        };
        ActiveVideoViewportSnapshot {
            project_dir: self.project_dir.clone(),
            composition_id: self.meta.composition_id.clone(),
            revision: self.revision,
            is_playing: self.playing,
            is_scrubbing: self.scrubbing,
            frame: self.evaluated_frame.clone(),
            video_source,
        }
    }

    /// Stops any active background decode worker cleanly.
    pub fn stop(&mut self) {
        if let Some(mut decoder) = self.decoder.take() {
            decoder.stop();
        }
        self.deferred_open = None;
        self.pending_open_path = None;
        if let Ok(mut slot) = self.pending_open.lock()
            && let Some(opened) = slot.take()
            && let Ok(mut dec) = opened.result
        {
            dec.stop();
        }
        self.active_cache_key = None;
        self.active_source_path = None;
        self.active_clip_id = None;
        self.last_requested_source_frame = None;
    }

    fn spawn_decoder_open(
        &mut self,
        open_path: PathBuf,
        open_cache_key: String,
        open_clip_id: String,
        open_source_time: Ticks,
    ) {
        let slot = Arc::clone(&self.pending_open);
        let wakeup = self.wakeup_slot.clone();
        let _ = std::thread::Builder::new()
            .name("zonda-video-open".to_string())
            .spawn(move || {
                let result = AsyncVideoDecoder::open(&open_path, wakeup.decoder_callback())
                    .inspect(|dec| {
                        dec.request_seek(open_source_time);
                    })
                    .map_err(|err| err.to_string());
                if let Ok(mut guard) = slot.lock() {
                    *guard = Some(PendingDecoderOpen {
                        source_path: open_path,
                        cache_key: open_cache_key,
                        clip_id: open_clip_id,
                        source_time: open_source_time,
                        result,
                    });
                }
                wakeup.wake();
            });
    }

    fn poll_pending_decoder_open(&mut self) {
        let ready = self
            .pending_open
            .lock()
            .ok()
            .and_then(|mut slot| slot.take());
        let Some(opened) = ready else {
            return;
        };
        if self.pending_open_path.as_deref() != Some(opened.source_path.as_path()) {
            if let Ok(mut stale) = opened.result {
                stale.stop();
            }
            return;
        }
        self.pending_open_path = None;
        match opened.result {
            Ok(dec) => {
                let source_frame_idx = dec
                    .probe()
                    .frame_rate
                    .ticks_to_frame_floor(opened.source_time)
                    .unwrap_or(0);
                self.decoder = Some(dec);
                self.stream_generation = self.stream_generation.saturating_add(1);
                self.active_source_path = Some(opened.source_path);
                self.active_cache_key = Some(opened.cache_key.clone());
                self.active_clip_id = Some(opened.clip_id);
                self.last_requested_source_frame = Some((opened.cache_key, source_frame_idx));
                self.last_error = None;
            }
            Err(err) => {
                self.last_error = Some(err);
                self.active_source_path = None;
                self.active_cache_key = None;
                self.active_clip_id = None;
            }
        }
    }

    fn sync_decoder_for_current_frame(&mut self, project: &Project, force_seek: bool) {
        self.sync_decoder_for_current_frame_ex(project, force_seek, true);
    }

    fn sync_decoder_for_current_frame_ex(
        &mut self,
        project: &Project,
        force_seek: bool,
        settle_headless: bool,
    ) {
        let primary_video: Option<EvaluatedVideoLayer> = self
            .evaluated_frame
            .video_layers()
            .into_iter()
            .next()
            .cloned();

        let Some(vid) = primary_video else {
            self.active_cache_key = None;
            self.active_clip_id = None;
            return;
        };

        let Some(media) = project.media.get(&vid.media_id) else {
            self.last_error = Some(format!("missing smart media record `{}`", vid.media_id));
            return;
        };
        let resolved_path = match resolve_smart_media_path(&self.project_dir, media) {
            Ok(path) => path,
            Err(err) => {
                self.last_error = Some(err.to_string());
                return;
            }
        };

        let cache_key = yuv_layer_cache_key(&vid.track_id, &vid.clip_id);
        let needs_reopen = self.decoder.is_none()
            || self.active_source_path.as_deref() != Some(resolved_path.as_path());
        let cache_key_changed = self.active_cache_key.as_deref() != Some(cache_key.as_str());

        if needs_reopen {
            if let Some(mut old) = self.decoder.take() {
                old.stop();
            }
            if !settle_headless {
                if self.pending_open_path.as_deref() != Some(resolved_path.as_path()) {
                    self.pending_open_path = Some(resolved_path.clone());
                    self.active_source_path = Some(resolved_path.clone());
                    self.active_cache_key = Some(cache_key.clone());
                    self.active_clip_id = Some(vid.clip_id.clone());
                    self.last_requested_source_frame = None;
                    if self.last_seen_t.is_none() {
                        // Defer FFmpeg open spawn by one frame so background decoder init never
                        // competes for CPU/L3 cache with the composition-switch layout frame.
                        self.deferred_open = Some((
                            resolved_path,
                            cache_key,
                            vid.clip_id.clone(),
                            vid.source_time,
                        ));
                    } else {
                        self.spawn_decoder_open(
                            resolved_path,
                            cache_key,
                            vid.clip_id.clone(),
                            vid.source_time,
                        );
                    }
                }
                return;
            }
            self.deferred_open = None;
            self.pending_open_path = None;
            match AsyncVideoDecoder::open(&resolved_path, self.wakeup_slot.decoder_callback()) {
                Ok(dec) => {
                    self.decoder = Some(dec);
                    self.stream_generation = self.stream_generation.saturating_add(1);
                    self.active_source_path = Some(resolved_path);
                    self.active_cache_key = Some(cache_key.clone());
                    self.active_clip_id = Some(vid.clip_id.clone());
                    self.last_requested_source_frame = None;
                    self.last_error = None;
                }
                Err(err) => {
                    self.last_error = Some(err.to_string());
                    self.active_source_path = None;
                    self.active_cache_key = None;
                    self.active_clip_id = None;
                    return;
                }
            }
        } else if cache_key_changed {
            // Same underlying source file (e.g., clip split or transcript cut): reuse the running
            // decoder and preserve stream_generation so the compositor keeps its monotonic
            // uploaded_video_seq (rejecting stale pre-seek frames) and retains the previous GPU
            // frame until the strictly newer post-seek frame lands under the new clip key.
            self.active_cache_key = Some(cache_key.clone());
            self.active_clip_id = Some(vid.clip_id.clone());
            self.last_requested_source_frame = None;
        }

        let Some(decoder) = self.decoder.as_ref() else {
            return;
        };

        let source_frame_idx = decoder
            .probe()
            .frame_rate
            .ticks_to_frame_floor(vid.source_time)
            .unwrap_or(0);
        let request_key = (cache_key, source_frame_idx);

        if force_seek || needs_reopen || cache_key_changed {
            self.last_requested_source_frame = Some(request_key);
            decoder.request_seek(vid.source_time);
            if self.headless && settle_headless {
                let _ = decoder.wait_until_settled(HEADLESS_DECODE_SETTLE_TIMEOUT);
            }
        } else if self.last_requested_source_frame.as_ref() != Some(&request_key) {
            self.last_requested_source_frame = Some(request_key);
            decoder.request_frame(vid.source_time);
            if self.headless && settle_headless {
                let _ = decoder.wait_until_settled(HEADLESS_DECODE_SETTLE_TIMEOUT);
            }
        }
    }
}

impl Drop for VideoPlaybackController {
    fn drop(&mut self) {
        self.stop();
    }
}

fn clamp_playhead(target: Ticks, duration: Ticks) -> Ticks {
    let dur = duration.as_i64().max(0);
    Ticks::new(target.as_i64().clamp(0, dur))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_timecode_uses_exact_integer_arithmetic() {
        assert_eq!(format_timecode(Ticks::ZERO), "00:00:00.000");
        assert_eq!(
            format_timecode(Ticks::from_millis(500).expect("500ms")),
            "00:00:00.500"
        );
        assert_eq!(
            format_timecode(Ticks::from_millis(61_250).expect("61.25s")),
            "00:01:01.250"
        );
        assert_eq!(
            format_timecode(Ticks::from_seconds(3661).expect("1h1m1s")),
            "01:01:01.000"
        );
        // Negative ticks clamp cleanly to 00:00:00.000
        assert_eq!(format_timecode(Ticks::new(-5000)), "00:00:00.000");
    }

    #[test]
    fn view_rebuild_counter_round_trips_tree_marker() {
        let counter = ViewRebuildCounter::new();
        assert_eq!(counter.count(), 0);
        assert_eq!(counter.record_rebuild(), 1);
        assert_eq!(counter.record_rebuild(), 2);
        assert_eq!(counter.count(), 2);

        let marker = ViewRebuildCounter::format_tree_marker(counter.count());
        assert_eq!(marker, "view_rebuilds=2");
        assert_eq!(ViewRebuildCounter::parse_tree_marker(&marker), Some(2));
        assert_eq!(ViewRebuildCounter::parse_tree_marker("other=2"), None);
    }
}
