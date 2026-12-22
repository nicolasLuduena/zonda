use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use zonda_doc::{
    CompositionKind, EvaluatedFrame, EvaluatedVideoLayer, Project, eval, resolve_smart_media_path,
};
use zonda_media::{AsyncVideoDecoder, FrameHandoff, WakeupCallback};
use zonda_render::{ProjectFonts, yuv_layer_cache_key};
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
    /// Fonts the Project's text layers can use by name.
    pub fonts: ProjectFonts,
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
    generation: u64,
    source_path: PathBuf,
    source_time: Ticks,
    result: Result<AsyncVideoDecoder, String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingOpenTarget {
    generation: u64,
    source_path: PathBuf,
    cache_key: String,
    clip_id: String,
    source_time: Ticks,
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
    fonts: ProjectFonts,
    active_cache_key: Option<String>,
    active_source_path: Option<PathBuf>,
    active_media_key: Option<(u64, String, String)>,
    active_clip_id: Option<String>,
    /// The file that could not be opened last. Only a seek or a new revision tries it again.
    unopenable_path: Option<PathBuf>,
    decoder: Option<AsyncVideoDecoder>,
    open_generation: Arc<AtomicU64>,
    pending_open: Arc<Mutex<Option<PendingDecoderOpen>>>,
    pending_open_target: Option<PendingOpenTarget>,
    deferred_open: bool,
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
            fonts: ProjectFonts::load(project_dir, project),
            active_cache_key: None,
            active_source_path: None,
            active_media_key: None,
            active_clip_id: None,
            unopenable_path: None,
            decoder: None,
            open_generation: Arc::new(AtomicU64::new(0)),
            pending_open: Arc::new(Mutex::new(None)),
            pending_open_target: None,
            deferred_open: false,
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
        self.fonts = ProjectFonts::load(project_dir, project);
        self.active_media_key = None;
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

    pub(crate) fn has_deferred_open(&self) -> bool {
        self.deferred_open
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
        if self.last_seen_t.is_some() && self.deferred_open {
            self.deferred_open = false;
            if let Some(target) = self.pending_open_target.clone() {
                self.spawn_decoder_open(target);
            }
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
            fonts: self.fonts.clone(),
        }
    }

    /// Stops any active background decode worker cleanly.
    pub fn stop(&mut self) {
        if let Some(mut decoder) = self.decoder.take() {
            decoder.stop();
        }
        self.bump_open_generation();
        self.deferred_open = false;
        self.pending_open_target = None;
        self.clear_pending_open_slot();
        self.active_cache_key = None;
        self.active_source_path = None;
        self.active_media_key = None;
        self.active_clip_id = None;
        self.last_requested_source_frame = None;
    }

    fn bump_open_generation(&self) -> u64 {
        self.open_generation
            .fetch_add(1, Ordering::AcqRel)
            .wrapping_add(1)
    }

    fn clear_pending_open_slot(&self) {
        if let Ok(mut slot) = self.pending_open.lock()
            && let Some(opened) = slot.take()
            && let Ok(mut dec) = opened.result
        {
            dec.stop();
        }
    }

    fn store_pending_decoder_open(
        slot: &Mutex<Option<PendingDecoderOpen>>,
        current_gen: &AtomicU64,
        opened: PendingDecoderOpen,
    ) -> bool {
        if current_gen.load(Ordering::Acquire) != opened.generation {
            if let Ok(mut stale) = opened.result {
                stale.stop();
            }
            return false;
        }
        match slot.lock() {
            Ok(mut guard) => {
                if current_gen.load(Ordering::Acquire) != opened.generation {
                    if let Ok(mut stale) = opened.result {
                        stale.stop();
                    }
                    return false;
                }
                if let Some(prev) = guard.as_ref()
                    && prev.generation >= opened.generation
                {
                    if let Ok(mut stale) = opened.result {
                        stale.stop();
                    }
                    return false;
                }
                if let Some(prev) = guard.replace(opened)
                    && let Ok(mut stale) = prev.result
                {
                    stale.stop();
                }
                true
            }
            Err(_) => {
                if let Ok(mut stale) = opened.result {
                    stale.stop();
                }
                false
            }
        }
    }

    fn spawn_decoder_open(&mut self, target: PendingOpenTarget) {
        let slot = Arc::clone(&self.pending_open);
        let current_gen = Arc::clone(&self.open_generation);
        let wakeup = self.wakeup_slot.clone();
        let spawn_res = std::thread::Builder::new()
            .name("zonda-video-open".to_string())
            .spawn(move || {
                if current_gen.load(Ordering::Acquire) != target.generation {
                    return;
                }
                let result =
                    AsyncVideoDecoder::open(&target.source_path, wakeup.decoder_callback())
                        .inspect(|dec| {
                            dec.request_seek(target.source_time);
                        })
                        .map_err(|err| err.to_string());
                let stored = Self::store_pending_decoder_open(
                    &slot,
                    &current_gen,
                    PendingDecoderOpen {
                        generation: target.generation,
                        source_path: target.source_path,
                        source_time: target.source_time,
                        result,
                    },
                );
                if stored {
                    wakeup.wake();
                }
            });
        if let Err(err) = spawn_res {
            self.pending_open_target = None;
            self.deferred_open = false;
            self.active_source_path = None;
            self.active_media_key = None;
            self.active_cache_key = None;
            self.active_clip_id = None;
            self.last_error = Some(format!("failed spawning video decoder open thread: {err}"));
        }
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
        let matches_target = self.pending_open_target.as_ref().is_some_and(|target| {
            target.generation == opened.generation && target.source_path == opened.source_path
        });
        if !matches_target {
            if let Ok(mut stale) = opened.result {
                stale.stop();
            }
            return;
        }
        let Some(target) = self.pending_open_target.take() else {
            if let Ok(mut stale) = opened.result {
                stale.stop();
            }
            return;
        };
        self.deferred_open = false;
        match opened.result {
            Ok(dec) => {
                if target.source_time != opened.source_time {
                    dec.request_seek(target.source_time);
                }
                let source_frame_idx = dec
                    .probe()
                    .frame_rate
                    .ticks_to_frame_floor(target.source_time)
                    .unwrap_or(0);
                self.unopenable_path = None;
                self.decoder = Some(dec);
                self.stream_generation = self.stream_generation.saturating_add(1);
                self.active_source_path = Some(target.source_path);
                self.active_cache_key = Some(target.cache_key.clone());
                self.active_clip_id = Some(target.clip_id);
                self.last_requested_source_frame = Some((target.cache_key, source_frame_idx));
                self.last_error = None;
            }
            Err(err) => {
                self.last_error = Some(err);
                self.unopenable_path = Some(target.source_path);
                self.active_source_path = None;
                self.active_media_key = None;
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
            if self.pending_open_target.is_some() || self.deferred_open {
                self.bump_open_generation();
                self.deferred_open = false;
                self.pending_open_target = None;
                self.clear_pending_open_slot();
                // The cancelled open may have been the one that works.
                self.unopenable_path = None;
            }
            self.active_cache_key = None;
            self.active_clip_id = None;
            return;
        };

        let Some(media) = project.media.get(&vid.media_id) else {
            self.last_error = Some(format!("missing smart media record `{}`", vid.media_id));
            return;
        };
        let resolved_path = if self.decoder.is_some()
            && let Some(cached_path) = self.active_source_path.as_ref()
            && self.active_media_key.as_ref().is_some_and(|(rev, id, path)| {
                *rev == self.revision && id == &vid.media_id && path == &media.asset_path
            })
        {
            cached_path.clone()
        } else {
            match resolve_smart_media_path(&self.project_dir, media) {
                Ok(path) => path,
                Err(err) => {
                    self.active_media_key = None;
                    self.last_error = Some(err.to_string());
                    return;
                }
            }
        };

        let cache_key = yuv_layer_cache_key(&vid.track_id, &vid.clip_id);
        // Opening blocks the UI thread, so a file that does not work is not opened again on every
        // tick of playback.
        if !force_seek && self.unopenable_path.as_deref() == Some(resolved_path.as_path()) {
            return;
        }
        let needs_reopen = self
            .decoder
            .as_ref()
            .is_none_or(|decoder| force_seek && decoder.has_failed())
            || self.active_source_path.as_deref() != Some(resolved_path.as_path());
        let cache_key_changed = self.active_cache_key.as_deref() != Some(cache_key.as_str());

        if needs_reopen {
            if let Some(mut old) = self.decoder.take() {
                old.stop();
            }
            if !settle_headless {
                if let Some(target) = self.pending_open_target.as_mut()
                    && target.source_path == resolved_path
                {
                    target.cache_key = cache_key.clone();
                    target.clip_id = vid.clip_id.clone();
                    target.source_time = vid.source_time;
                    self.active_cache_key = Some(cache_key);
                    self.active_clip_id = Some(vid.clip_id.clone());
                    return;
                }
                let generation = self.bump_open_generation();
                self.clear_pending_open_slot();
                let target = PendingOpenTarget {
                    generation,
                    source_path: resolved_path.clone(),
                    cache_key: cache_key.clone(),
                    clip_id: vid.clip_id.clone(),
                    source_time: vid.source_time,
                };
                self.pending_open_target = Some(target.clone());
                self.active_source_path = Some(resolved_path);
                self.active_cache_key = Some(cache_key);
                self.active_clip_id = Some(vid.clip_id.clone());
                self.last_requested_source_frame = None;
                if self.last_seen_t.is_none() {
                    // Defer FFmpeg open spawn by one frame so background decoder init never
                    // competes for CPU/L3 cache with the composition-switch layout frame.
                    self.deferred_open = true;
                } else {
                    self.deferred_open = false;
                    self.spawn_decoder_open(target);
                }
                return;
            }
            self.bump_open_generation();
            self.deferred_open = false;
            self.pending_open_target = None;
            self.clear_pending_open_slot();
            match AsyncVideoDecoder::open(&resolved_path, self.wakeup_slot.decoder_callback()) {
                Ok(dec) => {
                    self.unopenable_path = None;
                    self.decoder = Some(dec);
                    self.stream_generation = self.stream_generation.saturating_add(1);
                    self.active_source_path = Some(resolved_path);
                    self.active_media_key = Some((
                        self.revision,
                        vid.media_id.clone(),
                        media.asset_path.clone(),
                    ));
                    self.active_cache_key = Some(cache_key.clone());
                    self.active_clip_id = Some(vid.clip_id.clone());
                    self.last_requested_source_frame = None;
                    self.last_error = None;
                }
                Err(err) => {
                    self.last_error = Some(err.to_string());
                    self.unopenable_path = Some(resolved_path);
                    self.active_source_path = None;
                    self.active_media_key = None;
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
        self.active_media_key = Some((
            self.revision,
            vid.media_id.clone(),
            media.asset_path.clone(),
        ));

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

    fn make_timed_video_project(video_path: &Path) -> Project {
        use zonda_doc::{
            Clip, ColorRgba, Composition, CompositionKind, MediaKind, MediaStorage, Project,
            SmartMedia, Timeline, Track, TrackKind, Transform2D,
        };
        use zonda_time::Rational;

        let mut project = Project::new("Playback Unit Test", "2026-12-16T00:00:00Z").expect("proj");
        project.media.insert(
            "media-v1".to_string(),
            SmartMedia {
                id: "media-v1".to_string(),
                kind: MediaKind::Video,
                storage: MediaStorage::PathReference,
                asset_path: video_path.to_string_lossy().into_owned(),
                sha256: "a".repeat(64),
                size_bytes: 1024,
                width: 320,
                height: 180,
                duration: Some(Ticks::from_seconds(2).expect("2s")),
            },
        );
        project.compositions.insert(
            "comp-timed".to_string(),
            Composition {
                id: "comp-timed".to_string(),
                name: "Timed Reel".to_string(),
                body: CompositionKind::Timed {
                    timeline: Timeline {
                        width: 320,
                        height: 180,
                        background: ColorRgba::from_u8(0, 0, 0, 255),
                        frame_rate: FrameRate::FPS_30,
                        duration: Ticks::from_seconds(2).expect("2s"),
                        tracks: vec![Track {
                            id: "track-v1".to_string(),
                            name: "Video".to_string(),
                            kind: TrackKind::Video,
                            visible: true,
                            clips: vec![Clip {
                                id: "clip-v1".to_string(),
                                name: "Clip 1".to_string(),
                                media_id: "media-v1".to_string(),
                                timeline_in: Ticks::ZERO,
                                duration: Ticks::from_seconds(2).expect("2s"),
                                source_in: Ticks::ZERO,
                                playback_rate: Rational::ONE,
                                opacity: 1.0,
                                transform: Transform2D::identity(),
                            }],
                        }],
                    },
                },
            },
        );
        project
    }

    fn v1_fixture_path() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .expect("repo root")
            .join("tests")
            .join("fixtures")
            .join("v1_bt709_quads.mp4")
    }

    /// A controller that starts at zero and plays when ticked.
    fn playing_controller(
        project: &Project,
        headless: bool,
        settle_initial: bool,
    ) -> VideoPlaybackController {
        VideoPlaybackController::open_for_project_with_settle(
            Path::new("/nonexistent/playback-unit-test"),
            project,
            1,
            None,
            Some("comp-timed"),
            Ticks::ZERO,
            true,
            WakeupSlot::new(),
            headless,
            settle_initial,
        )
        .expect("timed controller")
    }

    /// Plays 1.5 s in steps of a 120 Hz display. The clip lasts 2 s, so it does not start over.
    fn tick_for_a_while(controller: &mut VideoPlaybackController, project: &Project) {
        for step in 0..180 {
            assert!(controller.tick(project, f64::from(step) / 120.0));
        }
    }

    fn dead_decoder(path: &Path) -> AsyncVideoDecoder {
        let dead = AsyncVideoDecoder::open(path, Box::new(|| panic!("worker dies on purpose")))
            .expect("open fixture");
        dead.request_seek(Ticks::ZERO);
        assert!(dead.wait_until_settled(HEADLESS_DECODE_SETTLE_TIMEOUT));
        assert!(dead.has_failed());
        dead
    }

    #[test]
    fn a_decoder_whose_worker_died_is_replaced_by_a_seek_and_not_by_playback() {
        let fixture = v1_fixture_path();
        let project = make_timed_video_project(&fixture);
        let mut controller = playing_controller(&project, true, true);
        controller.decoder = Some(dead_decoder(&fixture));
        let opens = controller.stream_generation;

        tick_for_a_while(&mut controller, &project);
        assert_eq!(controller.stream_generation, opens, "opened during playback");

        controller.seek_to(&project, Ticks::from_millis(500).expect("500ms"));
        assert_eq!(controller.stream_generation, opens + 1);
        let decoder = controller.decoder.as_ref().expect("new decoder");
        assert!(!decoder.has_failed());
        let frame = decoder.handoff().try_take_newer(0).expect("new frame");
        assert_eq!(frame.pts, Ticks::from_millis(500).expect("500ms"));
    }

    /// Copies a file that no decoder opens. Tests repair it by copying a good one over it.
    fn unopenable_clip(tmp: &tempfile::TempDir) -> PathBuf {
        let clip = std::fs::canonicalize(tmp.path()).expect("tmp").join("clip.mkv");
        let far_start = v1_fixture_path().with_file_name("media_far_start.mkv");
        std::fs::copy(far_start, &clip).expect("copy clip");
        clip
    }

    #[test]
    fn a_file_that_does_not_open_is_tried_again_by_a_seek_and_not_by_playback() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let clip = unopenable_clip(&tmp);
        let project = make_timed_video_project(&clip);
        let mut controller = playing_controller(&project, false, true);
        assert!(controller.last_error().is_some());

        // From now on every attempt to open the file works, and so would be counted.
        std::fs::copy(v1_fixture_path(), &clip).expect("replace clip");
        tick_for_a_while(&mut controller, &project);
        assert_eq!(controller.stream_generation, 0, "opened during playback");

        controller.seek_to(&project, Ticks::ZERO);
        assert_eq!(controller.stream_generation, 1);
        assert_eq!(controller.last_error(), None);
        tick_for_a_while(&mut controller, &project);
        assert_eq!(controller.stream_generation, 1);
    }

    #[test]
    fn a_file_that_does_not_open_in_the_background_is_not_tried_again_by_playback() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let clip = unopenable_clip(&tmp);
        let project = make_timed_video_project(&clip);
        let mut controller = playing_controller(&project, false, false);
        controller.pause();
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        while controller.last_error().is_none() {
            assert!(std::time::Instant::now() < deadline, "the open never failed");
            controller.tick(&project, 0.0);
            std::thread::sleep(Duration::from_millis(5));
        }

        std::fs::copy(v1_fixture_path(), &clip).expect("repair clip");
        controller.play();
        tick_for_a_while(&mut controller, &project);
        assert_eq!(controller.stream_generation, 0, "opened during playback");
    }

    #[test]
    fn a_repaired_file_plays_after_a_gap_cancelled_its_open() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let clip = unopenable_clip(&tmp);
        let mut project = make_timed_video_project(&clip);
        // The clip fills the first of two seconds.
        let composition = project.compositions.get_mut("comp-timed").expect("composition");
        let zonda_doc::CompositionKind::Timed { timeline } = &mut composition.body else {
            panic!("expected a timed composition");
        };
        timeline.tracks[0].clips[0].duration = Ticks::from_seconds(1).expect("1s");
        let mut controller = playing_controller(&project, false, true);
        assert!(controller.last_error().is_some());

        std::fs::copy(v1_fixture_path(), &clip).expect("repair clip");
        assert!(controller.sync_project(Path::new("/nonexistent"), &project, 2));
        assert!(controller.pending_open_target.is_some());
        // As if a thread were still opening the file.
        controller.deferred_open = false;

        controller.tick(&project, 0.0);
        controller.tick(&project, 1.5);
        assert!(controller.pending_open_target.is_none(), "the gap cancels the open");
        assert_eq!(controller.stream_generation, 0);

        // Playback starts over at two seconds.
        controller.tick(&project, 2.1);
        assert_eq!(controller.stream_generation, 1);
        assert_eq!(controller.last_error(), None);
    }

    #[test]
    fn stale_open_generation_does_not_clobber_newer_target() {
        let fixture = v1_fixture_path();
        let project = make_timed_video_project(&fixture);
        let mut controller = VideoPlaybackController::open_for_project_with_settle(
            Path::new("/tmp/playback-gen-test"),
            &project,
            1,
            None,
            Some("comp-timed"),
            Ticks::ZERO,
            false,
            WakeupSlot::new(),
            true,
            false,
        )
        .expect("timed controller");

        assert!(controller.has_deferred_open());
        let gen1 = controller
            .pending_open_target
            .as_ref()
            .expect("target gen1")
            .generation;
        let gen2 = controller.bump_open_generation();
        assert!(gen2 > gen1);

        // Worker finishing with stale gen1 must be rejected and never stored.
        let stored_stale = VideoPlaybackController::store_pending_decoder_open(
            &controller.pending_open,
            &controller.open_generation,
            PendingDecoderOpen {
                generation: gen1,
                source_path: fixture.clone(),
                source_time: Ticks::ZERO,
                result: Err("stale gen1 error".to_string()),
            },
        );
        assert!(!stored_stale, "stale generation must not be stored");
        assert!(controller.pending_open.lock().expect("lock").is_none());

        // Worker finishing with current gen2 succeeds, and a subsequent stale gen1 cannot clobber it.
        let stored_curr = VideoPlaybackController::store_pending_decoder_open(
            &controller.pending_open,
            &controller.open_generation,
            PendingDecoderOpen {
                generation: gen2,
                source_path: fixture.clone(),
                source_time: Ticks::from_millis(100).expect("100ms"),
                result: Err("gen2 marker".to_string()),
            },
        );
        assert!(stored_curr);

        let stored_late_stale = VideoPlaybackController::store_pending_decoder_open(
            &controller.pending_open,
            &controller.open_generation,
            PendingDecoderOpen {
                generation: gen1,
                source_path: fixture.clone(),
                source_time: Ticks::ZERO,
                result: Err("late stale clobber".to_string()),
            },
        );
        assert!(!stored_late_stale);
        assert_eq!(
            controller
                .pending_open
                .lock()
                .expect("lock")
                .as_ref()
                .map(|p| p.generation),
            Some(gen2),
            "gen2 slot entry must remain intact"
        );

        // Even if a stale generation reaches poll_pending_decoder_open, it must not clobber
        // a newer pending_open_target.
        controller
            .pending_open_target
            .as_mut()
            .expect("target")
            .generation = gen2.wrapping_add(1);
        controller.poll_pending_decoder_open();
        assert_eq!(
            controller
                .pending_open_target
                .as_ref()
                .map(|t| t.generation),
            Some(gen2.wrapping_add(1)),
            "mismatched poll result must leave newer pending_open_target untouched"
        );
        assert!(controller.decoder.is_none());
    }

    #[test]
    fn mid_open_seek_updates_target_and_issues_followup_seek() {
        let fixture = v1_fixture_path();
        let project = make_timed_video_project(&fixture);
        let mut controller = VideoPlaybackController::open_for_project_with_settle(
            Path::new("/tmp/playback-mid-open-seek"),
            &project,
            1,
            None,
            Some("comp-timed"),
            Ticks::ZERO,
            false,
            WakeupSlot::new(),
            true,
            false,
        )
        .expect("timed controller");

        let t_initial = Ticks::from_millis(200).expect("200ms");
        let t_latest = Ticks::from_millis(500).expect("500ms");

        // Scrub while still deferred updates the deferred target in place.
        controller.scrub_to_coalesced(&project, t_initial, false);
        assert!(controller.has_deferred_open());
        assert_eq!(
            controller
                .pending_open_target
                .as_ref()
                .map(|t| t.source_time),
            Some(t_initial)
        );

        // Simulate worker already spawned at `t_initial`, then a mid-open scrub arrives for `t_latest`.
        controller.deferred_open = false;
        let active_gen = controller
            .pending_open_target
            .as_ref()
            .expect("target")
            .generation;
        controller.scrub_to_coalesced(&project, t_latest, false);
        assert_eq!(
            controller
                .pending_open_target
                .as_ref()
                .map(|t| (t.generation, t.source_time)),
            Some((active_gen, t_latest)),
            "mid-open scrub on same path must preserve generation and update source_time"
        );

        // Worker finishes opening for `t_initial`; poll_pending_decoder_open must install the
        // decoder and issue a follow-up request_seek for `t_latest`.
        let dec = AsyncVideoDecoder::open(&fixture, Box::new(|| {})).expect("open fixture");
        dec.request_seek(t_initial);
        let stored = VideoPlaybackController::store_pending_decoder_open(
            &controller.pending_open,
            &controller.open_generation,
            PendingDecoderOpen {
                generation: active_gen,
                source_path: fixture.clone(),
                source_time: t_initial,
                result: Ok(dec),
            },
        );
        assert!(stored);

        controller.poll_pending_decoder_open();
        assert!(controller.pending_open_target.is_none());
        let installed = controller.decoder.as_ref().expect("decoder installed");
        let expected_frame_idx = installed
            .probe()
            .frame_rate
            .ticks_to_frame_floor(t_latest)
            .expect("frame idx");
        assert_eq!(
            controller.last_requested_source_frame,
            Some(("track-v1/clip-v1".to_string(), expected_frame_idx))
        );
        assert!(installed.wait_until_settled(Duration::from_secs(3)));
        let decoded = installed
            .handoff()
            .try_take_newer(0)
            .expect("decoded frame after follow-up seek");
        assert!(
            decoded.pts >= Ticks::from_millis(450).expect("450ms"),
            "follow-up seek must advance decoder to ~500ms, got {:?}",
            decoded.pts
        );
        installed.handoff().recycle(decoded);
    }

    #[test]
    fn deferred_open_lifecycle_clears_and_opens_after_second_tick() {
        let fixture = v1_fixture_path();
        let project = make_timed_video_project(&fixture);
        let mut controller = VideoPlaybackController::open_for_project_with_settle(
            Path::new("/tmp/playback-deferred-lifecycle"),
            &project,
            1,
            None,
            Some("comp-timed"),
            Ticks::ZERO,
            false,
            WakeupSlot::new(),
            true,
            false,
        )
        .expect("timed controller");

        assert!(controller.has_deferred_open());
        // First tick records last_seen_t while keeping open deferred past layout frame.
        let _ = controller.tick(&project, 0.0);
        assert!(controller.has_deferred_open());

        // Second tick clears deferred_open and spawns the off-thread decoder open.
        let _ = controller.tick(&project, 0.016);
        assert!(!controller.has_deferred_open());

        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while controller.decoder.is_none() && std::time::Instant::now() < deadline {
            let _ = controller.tick(&project, 0.032);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            controller.decoder.is_some(),
            "off-thread open must settle cleanly after deferred tick"
        );
    }
}
