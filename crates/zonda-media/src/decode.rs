use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use ffmpeg_next as ffmpeg;
use ffmpeg_next::format::Pixel;
use ffmpeg_next::format::stream::Disposition;
use ffmpeg_next::software::scaling::{Context as ScalingContext, Flags as ScalingFlags};
use ffmpeg_next::util::color::{Range as FfRange, Space as FfSpace};
use ffmpeg_next::util::frame::video::Video as FfVideoFrame;
use zonda_doc::{MAX_CANVAS_DIMENSION, validate_no_traversal};
use zonda_time::{FrameRate, Ticks};

use crate::display::{DisplayGeometry, copy_plane_oriented};
use crate::error::MediaError;
use crate::handoff::{ColorRange, ColorSpace, FrameHandoff, VideoFrame};

static FFMPEG_INIT: OnceLock<Result<(), String>> = OnceLock::new();

/// Opaque UI/host wakeup callback invoked when a decoded frame is published (zero `rune` imports).
pub type WakeupCallback = Box<dyn Fn() + Send + Sync>;

/// Probed container and video stream metadata returned by [`probe_video`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoProbe {
    /// Displayed width: sample aspect ratio and rotation are already applied.
    pub width: u32,
    /// Displayed height: rotation is already applied.
    pub height: u32,
    pub duration: Ticks,
    pub frame_rate: FrameRate,
    pub is_yuv420p: bool,
    pub color_space: ColorSpace,
    pub color_range: ColorRange,
    /// Canonical lowercase FFmpeg codec identifier name (for example `"h264"`).
    pub codec_name: String,
    /// Total number of video frames in the stream (probed from container index or packet count).
    pub frame_count: u64,
}

pub(crate) fn ensure_ffmpeg_initialized() -> Result<(), MediaError> {
    let result = FFMPEG_INIT.get_or_init(|| {
        ffmpeg::init().map_err(|err| err.to_string())?;
        ffmpeg::log::set_level(ffmpeg::log::Level::Quiet);
        Ok(())
    });
    match result {
        Ok(()) => Ok(()),
        Err(message) => Err(MediaError::FfmpegInit {
            message: message.clone(),
        }),
    }
}

/// Probes a video file's dimensions, duration, exact rational frame rate, pixel format, and color
/// metadata without mutating the source file or panicking on corrupt/truncated inputs.
pub fn probe_video(path: &Path) -> Result<VideoProbe, MediaError> {
    validate_no_traversal(path)?;
    ensure_ffmpeg_initialized()?;

    let meta = std::fs::metadata(path).map_err(|source| MediaError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if !meta.is_file() || meta.len() == 0 {
        return Err(MediaError::OpenFailed {
            path: path.to_path_buf(),
            message: "expected a non-empty regular video file".to_string(),
        });
    }

    let source = VideoSource::open(path)?;
    // Every decoder needs the timing, so a clip without a usable one must not be imported.
    source.timing(path)?;
    let VideoSource {
        mut ictx,
        stream_index,
        decoder,
        geometry,
    } = source;
    let (frame_rate, duration, stream_frames) = {
        let stream = video_stream(&ictx, stream_index, path)?;
        let frame_rate = extract_frame_rate(&stream);
        let duration = extract_duration_ticks(&ictx, &stream, frame_rate)?;
        (frame_rate, duration, stream.frames())
    };
    let frame_count = if stream_frames > 0 {
        u64::try_from(stream_frames).unwrap_or(0)
    } else {
        count_video_packets(&mut ictx, stream_index, duration, frame_rate)
    };

    let pixel_format = decoder.format();
    let (width, height) = geometry.display_size();
    Ok(VideoProbe {
        width,
        height,
        duration,
        frame_rate,
        is_yuv420p: pixel_format == Pixel::YUV420P,
        color_space: map_color_space(decoder.color_space()),
        color_range: map_color_range(decoder.color_range(), pixel_format),
        codec_name: decoder.id().name().to_string(),
        frame_count,
    })
}

/// An opened container with a decoder for its best video stream.
struct VideoSource {
    ictx: ffmpeg::format::context::Input,
    stream_index: usize,
    decoder: ffmpeg::decoder::Video,
    geometry: DisplayGeometry,
}

impl VideoSource {
    fn open(path: &Path) -> Result<Self, MediaError> {
        let open_failed = |err: ffmpeg::Error| MediaError::OpenFailed {
            path: path.to_path_buf(),
            message: err.to_string(),
        };
        let ictx = ffmpeg::format::input(path).map_err(open_failed)?;
        let (stream_index, decoder, geometry) = {
            let stream = best_video_stream(&ictx).ok_or_else(|| MediaError::NoVideoStream {
                path: path.to_path_buf(),
            })?;
            let decoder = ffmpeg::codec::context::Context::from_parameters(stream.parameters())
                .and_then(|context| context.decoder().video())
                .map_err(open_failed)?;
            let geometry =
                DisplayGeometry::of_stream(&ictx, &stream, decoder.width(), decoder.height())?;
            (stream.index(), decoder, geometry)
        };
        Ok(Self {
            ictx,
            stream_index,
            decoder,
            geometry,
        })
    }

    /// Time base and start time of the video stream.
    fn timing(&self, path: &Path) -> Result<(ffmpeg::Rational, Ticks), MediaError> {
        let stream = video_stream(&self.ictx, self.stream_index, path)?;
        let start_ticks = extract_start_time_ticks(&self.ictx, &stream)?;
        Ok((stream.time_base(), start_ticks))
    }
}

fn video_stream<'a>(
    ictx: &'a ffmpeg::format::context::Input,
    stream_index: usize,
    path: &Path,
) -> Result<ffmpeg::Stream<'a>, MediaError> {
    ictx.stream(stream_index)
        .ok_or_else(|| MediaError::NoVideoStream {
            path: path.to_path_buf(),
        })
}

/// Returns the video stream to show. Cover art is a video stream to FFmpeg, but never to Zonda.
fn best_video_stream(ictx: &ffmpeg::format::context::Input) -> Option<ffmpeg::Stream<'_>> {
    let is_cover_art =
        |stream: &ffmpeg::Stream<'_>| stream.disposition().contains(Disposition::ATTACHED_PIC);
    ictx.streams()
        .best(ffmpeg::media::Type::Video)
        .filter(|stream| !is_cover_art(stream))
        .or_else(|| {
            ictx.streams()
                .filter(|stream| stream.parameters().medium() == ffmpeg::media::Type::Video)
                .find(|stream| !is_cover_art(stream))
        })
}

const MAX_PROBE_PACKET_SCAN: u64 = 1_000_000;

fn count_video_packets(
    ictx: &mut ffmpeg::format::context::Input,
    video_stream_idx: usize,
    duration: Ticks,
    frame_rate: FrameRate,
) -> u64 {
    let mut count: u64 = 0;
    let mut scanned: u64 = 0;
    for (stream, _packet) in ictx.packets() {
        scanned = scanned.saturating_add(1);
        if scanned > MAX_PROBE_PACKET_SCAN {
            break;
        }
        if stream.index() == video_stream_idx {
            count = count.saturating_add(1);
        }
    }
    if count > 0 {
        return count;
    }
    if duration > Ticks::ZERO
        && let Ok(frames) = frame_rate.ticks_to_frame_floor(duration)
        && frames > 0
    {
        return u64::try_from(frames).unwrap_or(0);
    }
    0
}

/// Maximum forward timestamp gap serviced by decoding sequentially from the current decoder
/// position without seeking or flushing (5 seconds).
const FORWARD_DECODE_WINDOW_SECS: i64 = 5;

/// Reusable synchronous FFmpeg video decoder session for deterministic frame-by-frame offline
/// export without spawning a background thread per frame.
///
/// Keeps demuxer and decoder state between calls so monotonic forward playback decodes each frame
/// once without repeated GOP-prefix re-decoding, buffers any decoded overshoot frame(s) for
/// subsequent calls, and only seeks/flushes on backward jumps or large forward gaps.
pub struct VideoDecoderSession {
    probe: VideoProbe,
    ictx: ffmpeg::format::context::Input,
    video_stream_idx: usize,
    time_base: ffmpeg::Rational,
    stream_start_ticks: Ticks,
    decoder: ffmpeg::decoder::Video,
    converter: FrameConverter,
    current: Option<DecodedPicture>,
    buffered_ahead: VecDeque<DecodedPicture>,
    last_decoded_pts: Option<Ticks>,
    at_eof: bool,
    seek_count: u64,
    decoded_frame_count: u64,
}

impl VideoDecoderSession {
    /// Opens `path` read-only and prepares the FFmpeg video decoder for repeated timestamp queries.
    pub fn open(path: &Path) -> Result<Self, MediaError> {
        let probe = probe_video(path)?;
        let source = VideoSource::open(path)?;
        let (time_base, stream_start_ticks) = source.timing(path)?;
        let converter = FrameConverter::new(&probe, source.geometry);
        Ok(Self {
            probe,
            ictx: source.ictx,
            video_stream_idx: source.stream_index,
            time_base,
            stream_start_ticks,
            decoder: source.decoder,
            converter,
            current: None,
            buffered_ahead: VecDeque::new(),
            last_decoded_pts: None,
            at_eof: false,
            seek_count: 0,
            decoded_frame_count: 0,
        })
    }

    pub fn probe(&self) -> &VideoProbe {
        &self.probe
    }

    /// Total number of FFmpeg container seeks performed by this session.
    pub fn seek_count(&self) -> u64 {
        self.seek_count
    }

    /// Total number of video frames decoded from FFmpeg by this session.
    pub fn decoded_frame_count(&self) -> u64 {
        self.decoded_frame_count
    }

    /// Decodes the exact planar `YUV420P` video frame active at `target` ticks using the identical
    /// frame selection semantics as [`decode_frame_at`], while streaming forward sequentially
    /// without seeking or flushing across consecutive frames.
    pub fn decode_at(&mut self, target: Ticks) -> Result<VideoFrame, MediaError> {
        if target < Ticks::ZERO {
            return Err(MediaError::SeekFailed {
                target,
                message: "seek timestamp cannot be negative".to_string(),
            });
        }

        let forward_window = Ticks::from_seconds(FORWARD_DECODE_WINDOW_SECS)?;

        // 1. Check whether `current` and/or `buffered_ahead` already satisfy `target`, or whether
        //    we need to seek+flush (backward jump or forward gap beyond the bounded window).
        let needs_seek = if let Some(cur) = self.current.as_ref() {
            if target < cur.pts {
                true
            } else {
                // Consume any already-decoded lookahead frames whose PTS <= target.
                while self
                    .buffered_ahead
                    .front()
                    .is_some_and(|next| next.pts <= target)
                {
                    if let Some(next) = self.buffered_ahead.pop_front() {
                        self.current = Some(next);
                    }
                }
                if let Some(cur) = self.current.as_ref() {
                    if cur.pts == target {
                        return self.converter.convert_new(cur);
                    }
                    // If the next decoded frame overshoots `target`, `cur` is exact (cur.pts <= target < next.pts).
                    if self
                        .buffered_ahead
                        .front()
                        .is_some_and(|next| next.pts > target)
                    {
                        return self.converter.convert_new(cur);
                    }
                    // At EOF with no buffered frames ahead, hold the final frame of the stream.
                    if self.at_eof {
                        return self.converter.convert_new(cur);
                    }
                    let delta = target.as_i64().saturating_sub(cur.pts.as_i64());
                    delta > forward_window.as_i64()
                } else {
                    true
                }
            }
        } else {
            // Initial call on a fresh session: decode straight from the beginning when target is
            // within the forward window; otherwise seek directly near target.
            target > forward_window
        };

        if needs_seek {
            self.seek_and_reset(target)?;
        }

        self.decode_forward_to(target)?;

        // If every frame in the stream had PTS > target (e.g., stream starts after target),
        // match `decode_frame_at` by returning the first decodable frame.
        if self.current.is_none() {
            self.current = self.buffered_ahead.pop_front();
        }
        match self.current.as_ref() {
            Some(cur) => self.converter.convert_new(cur),
            None => Err(MediaError::DecodeFailed {
                message: "stream produced no decodable video frames".to_string(),
            }),
        }
    }

    fn seek_and_reset(&mut self, target: Ticks) -> Result<(), MediaError> {
        let clamped_target = target.max(Ticks::ZERO);
        let av_tb_den = i64::from(ffmpeg::ffi::AV_TIME_BASE);
        let abs_target = self.stream_start_ticks.checked_add(clamped_target)?;
        let seek_us = abs_target.to_time_base(1, av_tb_den)?;
        let start_us = self.stream_start_ticks.to_time_base(1, av_tb_den)?;
        if self.ictx.seek(seek_us, ..seek_us).is_err()
            && self.ictx.seek(start_us, ..start_us).is_err()
            && self.ictx.seek(start_us, ..).is_err()
        {
            let _ = self.ictx.seek(0, ..);
        }
        self.decoder.flush();
        self.current = None;
        self.buffered_ahead.clear();
        self.last_decoded_pts = None;
        self.at_eof = false;
        self.seek_count = self.seek_count.saturating_add(1);
        Ok(())
    }

    fn decode_forward_to(&mut self, target: Ticks) -> Result<(), MediaError> {
        let tb_num = i64::from(self.time_base.numerator());
        let tb_den = i64::from(self.time_base.denominator());
        let frame_step = self
            .probe
            .frame_rate
            .ticks_per_frame()
            .unwrap_or_else(|_| Ticks::from_millis(33).unwrap_or(Ticks::ZERO));

        let mut decoded = FfVideoFrame::empty();

        // Drain any frames already queued in FFmpeg's decoder before pulling new packets.
        if drain_session_frames(
            &mut self.decoder,
            &mut decoded,
            tb_num,
            tb_den,
            self.stream_start_ticks,
            frame_step,
            target,
            &mut self.current,
            &mut self.buffered_ahead,
            &mut self.last_decoded_pts,
            &mut self.decoded_frame_count,
            false,
        )? {
            return Ok(());
        }

        let mut reached_target = false;
        for (stream, packet) in self.ictx.packets() {
            if stream.index() != self.video_stream_idx {
                continue;
            }
            if self.decoder.send_packet(&packet).is_err() {
                continue;
            }
            if drain_session_frames(
                &mut self.decoder,
                &mut decoded,
                tb_num,
                tb_den,
                self.stream_start_ticks,
                frame_step,
                target,
                &mut self.current,
                &mut self.buffered_ahead,
                &mut self.last_decoded_pts,
                &mut self.decoded_frame_count,
                false,
            )? {
                reached_target = true;
                break;
            }
        }

        if !reached_target && !self.at_eof {
            let _ = self.decoder.send_eof();
            self.at_eof = true;
            let _ = drain_session_frames(
                &mut self.decoder,
                &mut decoded,
                tb_num,
                tb_den,
                self.stream_start_ticks,
                frame_step,
                target,
                &mut self.current,
                &mut self.buffered_ahead,
                &mut self.last_decoded_pts,
                &mut self.decoded_frame_count,
                true,
            )?;
        }

        Ok(())
    }
}

/// A picture as FFmpeg decoded it. Turning and scaling cost more than decoding, so only pictures
/// that are shown go through [`FrameConverter`].
struct DecodedPicture {
    pts: Ticks,
    av_frame: FfVideoFrame,
}

#[allow(clippy::too_many_arguments)]
fn drain_session_frames(
    decoder: &mut ffmpeg::decoder::Video,
    decoded: &mut FfVideoFrame,
    tb_num: i64,
    tb_den: i64,
    stream_start_ticks: Ticks,
    frame_step: Ticks,
    target: Ticks,
    current: &mut Option<DecodedPicture>,
    buffered_ahead: &mut VecDeque<DecodedPicture>,
    last_decoded_pts: &mut Option<Ticks>,
    decoded_frame_count: &mut u64,
    draining_eof: bool,
) -> Result<bool, MediaError> {
    let mut reached_target = false;
    while decoder.receive_frame(decoded).is_ok() {
        let pts_ticks = compute_frame_pts_ticks(
            decoded,
            tb_num,
            tb_den,
            stream_start_ticks,
            last_decoded_pts.is_some(),
            last_decoded_pts.unwrap_or(Ticks::ZERO),
            frame_step,
        )?;
        *last_decoded_pts = Some(pts_ticks);
        *decoded_frame_count = decoded_frame_count.saturating_add(1);

        let picture = DecodedPicture {
            pts: pts_ticks,
            av_frame: std::mem::replace(decoded, FfVideoFrame::empty()),
        };
        if current.is_none() || pts_ticks <= target {
            let first_overshot = pts_ticks > target;
            *current = Some(picture);
            if pts_ticks == target || first_overshot {
                reached_target = true;
                if !draining_eof {
                    // Stop pulling further frames once target is matched; any remaining decoder
                    // frames will be drained first on the next `decode_at` call.
                    break;
                }
            }
        } else {
            // Frame overshot `target`: hold it in `buffered_ahead` so the next forward call can
            // reuse it without re-decoding.
            buffered_ahead.push_back(picture);
            reached_target = true;
            if !draining_eof {
                break;
            }
        }
    }
    Ok(reached_target)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DecodeRequestKind {
    /// Explicit seek: always publish the resolved frame even if its PTS matches the last published frame.
    Seek,
    /// Continuous playback advance: skip redundant publishes/wakeups if the resolved PTS is unchanged.
    Playback,
}

struct MailboxState {
    pending_seek: Option<(Ticks, DecodeRequestKind)>,
    coalesced_seeks: u64,
    in_flight: bool,
    shutdown: bool,
    last_error: Option<String>,
    /// Why the worker is gone. Once set, no request is ever queued again.
    fatal_error: Option<String>,
}

struct SeekMailbox {
    state: Mutex<MailboxState>,
    condvar: Condvar,
}

impl SeekMailbox {
    fn new() -> Self {
        Self {
            state: Mutex::new(MailboxState {
                pending_seek: None,
                coalesced_seeks: 0,
                in_flight: false,
                shutdown: false,
                last_error: None,
                fatal_error: None,
            }),
            condvar: Condvar::new(),
        }
    }

    fn request(&self, target: Ticks, kind: DecodeRequestKind) {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.fatal_error.is_some() {
            return;
        }
        if guard.pending_seek.is_some() {
            guard.coalesced_seeks = guard.coalesced_seeks.saturating_add(1);
        }
        // Preserve an explicit Seek if one was pending and a Playback tick arrives for the same slot;
        // otherwise latest target wins.
        let effective_kind = match (guard.pending_seek, kind) {
            (Some((_, DecodeRequestKind::Seek)), DecodeRequestKind::Playback) => {
                DecodeRequestKind::Seek
            }
            _ => kind,
        };
        guard.pending_seek = Some((target, effective_kind));
        guard.last_error = None;
        self.condvar.notify_all();
    }

    fn request_seek(&self, target: Ticks) {
        self.request(target, DecodeRequestKind::Seek);
    }

    fn request_frame(&self, target: Ticks) {
        self.request(target, DecodeRequestKind::Playback);
    }

    fn has_pending_seek_or_shutdown(&self) -> bool {
        let guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.pending_seek.is_some() || guard.shutdown
    }

    fn wait_for_work(&self) -> Option<(Ticks, DecodeRequestKind)> {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.in_flight {
            guard.in_flight = false;
            self.condvar.notify_all();
        }
        loop {
            if guard.shutdown {
                return None;
            }
            if let Some(req) = guard.pending_seek.take() {
                guard.in_flight = true;
                // An error of the request before may have arrived after this one was queued.
                guard.last_error = None;
                return Some(req);
            }
            guard = self
                .condvar
                .wait(guard)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
    }

    fn wait_until_settled(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        loop {
            if guard.shutdown || (guard.pending_seek.is_none() && !guard.in_flight) {
                return true;
            }
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let remaining = deadline.saturating_duration_since(now);
            let (next_guard, _) = self
                .condvar
                .wait_timeout(guard, remaining)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard = next_guard;
        }
    }

    fn set_error(&self, message: String) {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.last_error = Some(message);
        self.condvar.notify_all();
    }

    /// Records that the worker is gone: every later request fails with `message`, and nothing
    /// waits for the worker any more. The first reason is kept.
    ///
    /// Returns whether this is news, which it is not after a shutdown or an earlier fatal error.
    fn set_fatal_error(&self, message: String) -> bool {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.shutdown || guard.fatal_error.is_some() {
            return false;
        }
        guard.fatal_error = Some(message);
        guard.pending_seek = None;
        guard.in_flight = false;
        self.condvar.notify_all();
        true
    }

    fn last_error(&self) -> Option<String> {
        let guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.fatal_error.as_ref().or(guard.last_error.as_ref()).cloned()
    }

    fn has_failed(&self) -> bool {
        let guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.fatal_error.is_some()
    }

    fn coalesced_seek_count(&self) -> u64 {
        let guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.coalesced_seeks
    }

    fn signal_shutdown(&self) {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.shutdown = true;
        guard.in_flight = false;
        self.condvar.notify_all();
    }
}

/// Asynchronous FFmpeg video decoder with recycled 3-buffer planar `YUV420P` handoff,
/// coalesced `pending_seek` mailbox, automatic `swscale` fallback, and opaque wakeup callback.
pub struct AsyncVideoDecoder {
    probe: VideoProbe,
    handoff: Arc<FrameHandoff>,
    mailbox: Arc<SeekMailbox>,
    worker: Option<JoinHandle<()>>,
}

impl AsyncVideoDecoder {
    /// Opens `path` and spawns the background decode thread.
    pub fn open(path: &Path, wakeup: WakeupCallback) -> Result<Self, MediaError> {
        let probe = probe_video(path)?;
        let path_buf = path.to_path_buf();
        let handoff = Arc::new(FrameHandoff::new());
        let mailbox = Arc::new(SeekMailbox::new());

        let worker_handoff = Arc::clone(&handoff);
        let worker_mailbox = Arc::clone(&mailbox);
        let worker_probe = probe.clone();

        let worker = thread::Builder::new()
            .name("zonda-media-decode".to_string())
            .spawn(move || {
                decode_worker_loop(
                    &path_buf,
                    worker_probe,
                    &worker_handoff,
                    &worker_mailbox,
                    &wakeup,
                );
            })
            .map_err(|source| MediaError::Io {
                path: path.to_path_buf(),
                source,
            })?;

        Ok(Self {
            probe,
            handoff,
            mailbox,
            worker: Some(worker),
        })
    }

    pub fn handoff(&self) -> Arc<FrameHandoff> {
        Arc::clone(&self.handoff)
    }

    pub fn probe(&self) -> &VideoProbe {
        &self.probe
    }

    /// Overwrites the coalesced `pending_seek` slot and wakes the decode worker, publishing the
    /// resolved frame into [`FrameHandoff`].
    pub fn request_seek(&self, target: Ticks) {
        self.mailbox.request_seek(target);
    }

    /// Coalesced playback request advancing sequentially forward without seeking/flushing when
    /// `target` stays within the forward decode window, and suppressing duplicate publishes when
    /// `target` resolves to the already-published video frame PTS.
    pub fn request_frame(&self, target: Ticks) {
        self.mailbox.request_frame(target);
    }

    /// Waits up to `timeout` until all pending decode work has settled (useful in deterministic
    /// headless test snapshots; never needed on the live 120Hz render thread).
    pub fn wait_until_settled(&self, timeout: Duration) -> bool {
        self.mailbox.wait_until_settled(timeout)
    }

    /// Returns how many stale seek requests were coalesced before decoding began.
    pub fn coalesced_seek_count(&self) -> u64 {
        self.mailbox.coalesced_seek_count()
    }

    /// Returns the most recent structured decode error reported by the background thread, if any.
    ///
    /// The next request clears it, unless the background thread stopped for good: then every
    /// request fails and the error stays.
    pub fn last_error(&self) -> Option<String> {
        self.mailbox.last_error()
    }

    /// Whether the background thread is gone because of a fatal error. Only a new decoder can show
    /// this file again.
    pub fn has_failed(&self) -> bool {
        self.mailbox.has_failed()
    }

    /// Cleanly signals shutdown and joins the background decode worker thread.
    pub fn stop(&mut self) {
        self.mailbox.signal_shutdown();
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for AsyncVideoDecoder {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Decodes a single planar `YUV420P` frame at `target` ticks using [`AsyncVideoDecoder`] and its
/// opaque wakeup callback.
pub fn decode_frame_at(path: &Path, target: Ticks) -> Result<VideoFrame, MediaError> {
    if target < Ticks::ZERO {
        return Err(MediaError::SeekFailed {
            target,
            message: "seek timestamp cannot be negative".to_string(),
        });
    }

    let wake_signal = Arc::new((Mutex::new(false), Condvar::new()));
    let wake_signal_cb = Arc::clone(&wake_signal);
    let mut decoder = AsyncVideoDecoder::open(
        path,
        Box::new(move || {
            let (lock, cvar) = &*wake_signal_cb;
            let mut ready = lock
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            *ready = true;
            cvar.notify_one();
        }),
    )?;

    let handoff = decoder.handoff();
    decoder.request_seek(target);

    let deadline = Instant::now() + Duration::from_secs(10);
    let result = loop {
        if let Some(frame) = handoff.try_take_newer(0) {
            break Ok(frame);
        }
        if let Some(message) = decoder.last_error() {
            break Err(MediaError::DecodeFailed { message });
        }
        let now = Instant::now();
        if now >= deadline {
            break Err(MediaError::SeekFailed {
                target,
                message: "timed out waiting for decoded video frame".to_string(),
            });
        }
        let remaining = deadline.saturating_duration_since(now);
        let (lock, cvar) = &*wake_signal;
        let guard = lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let (mut guard, _) = cvar
            .wait_timeout(guard, remaining.min(Duration::from_millis(50)))
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = false;
    };

    decoder.stop();
    result
}

struct WorkerDecodeState {
    current: Option<DecodedPicture>,
    buffered_ahead: VecDeque<DecodedPicture>,
    last_decoded_pts: Option<Ticks>,
    last_published_pts: Option<Ticks>,
    at_eof: bool,
    /// Set whenever the demuxer/decoder may no longer be aligned with `current` (e.g. after a
    /// decode error or after a seek/packet feed preempted before any frame was decoded), forcing
    /// the next request to seek and flush unconditionally.
    needs_resync: bool,
    decoded_frame_count: u64,
}

impl WorkerDecodeState {
    fn new() -> Self {
        Self {
            current: None,
            buffered_ahead: VecDeque::new(),
            last_decoded_pts: None,
            last_published_pts: None,
            at_eof: false,
            needs_resync: false,
            decoded_frame_count: 0,
        }
    }

    fn reset_stream_state(&mut self) {
        self.current = None;
        self.buffered_ahead.clear();
        self.last_decoded_pts = None;
        self.at_eof = false;
    }
}

/// Marks the worker as stopped when its thread ends for any reason, including a panic.
struct WorkerExitGuard<'a> {
    mailbox: &'a SeekMailbox,
    wakeup: &'a WakeupCallback,
}

impl WorkerExitGuard<'_> {
    fn fail(&self, message: String) {
        if self.mailbox.set_fatal_error(message) {
            // The panic may come from the callback itself, and a second one must not get out of
            // `drop`, where it would abort the process.
            let _ = catch_unwind(AssertUnwindSafe(self.wakeup));
        }
    }
}

impl Drop for WorkerExitGuard<'_> {
    fn drop(&mut self) {
        self.fail("video decode worker stopped unexpectedly".to_string());
    }
}

fn decode_worker_loop(
    path: &Path,
    probe: VideoProbe,
    handoff: &FrameHandoff,
    mailbox: &SeekMailbox,
    wakeup: &WakeupCallback,
) {
    let exit_guard = WorkerExitGuard { mailbox, wakeup };
    if let Err(err) = run_decode_worker(path, &probe, handoff, mailbox, wakeup) {
        exit_guard.fail(err.to_string());
    }
}

/// Serves requests until shutdown. An `Err` is fatal: the worker could not open its stream.
fn run_decode_worker(
    path: &Path,
    probe: &VideoProbe,
    handoff: &FrameHandoff,
    mailbox: &SeekMailbox,
    wakeup: &WakeupCallback,
) -> Result<(), MediaError> {
    let source = VideoSource::open(path)?;
    let (time_base, stream_start_ticks) = source.timing(path)?;
    let VideoSource {
        mut ictx,
        stream_index: video_stream_idx,
        mut decoder,
        geometry,
    } = source;
    let mut converter = FrameConverter::new(probe, geometry);
    let mut state = WorkerDecodeState::new();

    while let Some((target, kind)) = mailbox.wait_for_work() {
        let outcome = decode_worker_target(
            &mut ictx,
            video_stream_idx,
            &mut decoder,
            time_base,
            stream_start_ticks,
            probe,
            &mut state,
            target,
            mailbox,
        )
        .and_then(|outcome| match (outcome, state.current.as_ref()) {
            // A preempted request keeps `state` intact: frames were only consumed via
            // `drain_session_frames` and preemption is checked before pulling the next packet, so
            // `current`/`buffered_ahead` and `needs_resync` still match the exact demuxer/decoder
            // position.
            (SeekOutcome::Preempted, _) | (SeekOutcome::Decoded, None) => Ok(()),
            (SeekOutcome::Decoded, Some(cur)) => {
                let suppress_duplicate = kind == DecodeRequestKind::Playback
                    && state.last_published_pts == Some(cur.pts);
                if !suppress_duplicate {
                    let mut out_frame = handoff.checkout_write_buffer();
                    converter.convert(cur, &mut out_frame)?;
                    let _ = handoff.publish(out_frame);
                    state.last_published_pts = Some(cur.pts);
                    wakeup();
                }
                Ok(())
            }
        });
        if let Err(err) = outcome {
            state.reset_stream_state();
            state.needs_resync = true;
            // The viewer was told about the error, so the next frame is news even when it is the
            // one shown before.
            state.last_published_pts = None;
            mailbox.set_error(err.to_string());
            wakeup();
        }
    }
    Ok(())
}

enum SeekOutcome {
    Decoded,
    Preempted,
}

#[allow(clippy::too_many_arguments)]
fn decode_worker_target(
    ictx: &mut ffmpeg::format::context::Input,
    video_stream_idx: usize,
    decoder: &mut ffmpeg::decoder::Video,
    time_base: ffmpeg::Rational,
    stream_start_ticks: Ticks,
    probe: &VideoProbe,
    state: &mut WorkerDecodeState,
    target: Ticks,
    mailbox: &SeekMailbox,
) -> Result<SeekOutcome, MediaError> {
    let clamped_target = target.max(Ticks::ZERO);
    let forward_window = Ticks::from_seconds(FORWARD_DECODE_WINDOW_SECS)?;

    let needs_seek = if state.needs_resync {
        true
    } else if let Some(cur) = state.current.as_ref() {
        if clamped_target < cur.pts {
            true
        } else {
            while state
                .buffered_ahead
                .front()
                .is_some_and(|next| next.pts <= clamped_target)
            {
                if let Some(next) = state.buffered_ahead.pop_front() {
                    state.current = Some(next);
                }
            }
            if let Some(cur) = state.current.as_ref() {
                if cur.pts == clamped_target
                    || state
                        .buffered_ahead
                        .front()
                        .is_some_and(|next| next.pts > clamped_target)
                    || state.at_eof
                {
                    return Ok(SeekOutcome::Decoded);
                }
                let delta = clamped_target.as_i64().saturating_sub(cur.pts.as_i64());
                delta > forward_window.as_i64()
            } else {
                true
            }
        }
    } else {
        clamped_target > forward_window
    };

    if needs_seek {
        let av_tb_den = i64::from(ffmpeg::ffi::AV_TIME_BASE);
        let abs_target = stream_start_ticks.checked_add(clamped_target)?;
        let seek_us = abs_target.to_time_base(1, av_tb_den)?;
        let start_us = stream_start_ticks.to_time_base(1, av_tb_den)?;
        if ictx.seek(seek_us, ..seek_us).is_err()
            && ictx.seek(start_us, ..start_us).is_err()
            && ictx.seek(start_us, ..).is_err()
        {
            let _ = ictx.seek(0, ..);
        }
        decoder.flush();
        state.reset_stream_state();
        // Demuxer is no longer guaranteed at stream start until a decoded frame establishes `current`.
        state.needs_resync = true;
    }

    let tb_num = i64::from(time_base.numerator());
    let tb_den = i64::from(time_base.denominator());
    let frame_step = probe
        .frame_rate
        .ticks_per_frame()
        .unwrap_or_else(|_| Ticks::from_millis(33).unwrap_or(Ticks::ZERO));

    let mut decoded = FfVideoFrame::empty();

    if drain_session_frames(
        decoder,
        &mut decoded,
        tb_num,
        tb_den,
        stream_start_ticks,
        frame_step,
        clamped_target,
        &mut state.current,
        &mut state.buffered_ahead,
        &mut state.last_decoded_pts,
        &mut state.decoded_frame_count,
        false,
    )? {
        return finish_worker_target(state);
    }

    if state.current.is_some() {
        state.needs_resync = false;
    }

    if mailbox.has_pending_seek_or_shutdown() {
        return Ok(SeekOutcome::Preempted);
    }

    let mut reached_target = false;
    for (stream, packet) in ictx.packets() {
        if stream.index() != video_stream_idx {
            if mailbox.has_pending_seek_or_shutdown() {
                return Ok(SeekOutcome::Preempted);
            }
            continue;
        }
        if state.current.is_none() {
            state.needs_resync = true;
        }
        if decoder.send_packet(&packet).is_ok()
            && drain_session_frames(
                decoder,
                &mut decoded,
                tb_num,
                tb_den,
                stream_start_ticks,
                frame_step,
                clamped_target,
                &mut state.current,
                &mut state.buffered_ahead,
                &mut state.last_decoded_pts,
                &mut state.decoded_frame_count,
                false,
            )?
        {
            reached_target = true;
            break;
        }
        if state.current.is_some() {
            state.needs_resync = false;
        }
        if mailbox.has_pending_seek_or_shutdown() {
            return Ok(SeekOutcome::Preempted);
        }
    }

    if !reached_target && !state.at_eof && !mailbox.has_pending_seek_or_shutdown() {
        let _ = decoder.send_eof();
        state.at_eof = true;
        let _ = drain_session_frames(
            decoder,
            &mut decoded,
            tb_num,
            tb_den,
            stream_start_ticks,
            frame_step,
            clamped_target,
            &mut state.current,
            &mut state.buffered_ahead,
            &mut state.last_decoded_pts,
            &mut state.decoded_frame_count,
            true,
        )?;
    }

    if state.current.is_some() {
        state.needs_resync = false;
    }

    if mailbox.has_pending_seek_or_shutdown() {
        return Ok(SeekOutcome::Preempted);
    }

    finish_worker_target(state)
}

fn finish_worker_target(state: &mut WorkerDecodeState) -> Result<SeekOutcome, MediaError> {
    if state.current.is_some() {
        state.needs_resync = false;
        Ok(SeekOutcome::Decoded)
    } else if let Some(first) = state.buffered_ahead.pop_front() {
        state.current = Some(first);
        state.needs_resync = false;
        Ok(SeekOutcome::Decoded)
    } else {
        state.needs_resync = true;
        Err(MediaError::DecodeFailed {
            message: "stream produced no decodable video frames".to_string(),
        })
    }
}

fn compute_frame_pts_ticks(
    frame: &FfVideoFrame,
    tb_num: i64,
    tb_den: i64,
    stream_start_ticks: Ticks,
    has_previous: bool,
    previous_pts: Ticks,
    frame_step: Ticks,
) -> Result<Ticks, MediaError> {
    if let Some(raw_pts) = frame.timestamp().or_else(|| frame.pts())
        && tb_num > 0
        && tb_den > 0
    {
        let abs_pts = Ticks::from_time_base(raw_pts, tb_num, tb_den)?;
        return Ok(abs_pts.checked_sub(stream_start_ticks)?);
    }
    if has_previous {
        Ok(previous_pts.checked_add(frame_step)?)
    } else {
        Ok(Ticks::ZERO)
    }
}

struct CachedScaler {
    src_format: Pixel,
    src_width: u32,
    src_height: u32,
    ctx: ScalingContext,
    scratch: FfVideoFrame,
}

/// Turns decoded pictures into upright, square-pixel planar `YUV420P` frames of one fixed size.
struct FrameConverter {
    geometry: DisplayGeometry,
    default_space: ColorSpace,
    default_range: ColorRange,
    scaler: Option<CachedScaler>,
}

impl FrameConverter {
    fn new(probe: &VideoProbe, geometry: DisplayGeometry) -> Self {
        Self {
            geometry,
            default_space: probe.color_space,
            default_range: probe.color_range,
            scaler: None,
        }
    }

    fn convert_new(&mut self, picture: &DecodedPicture) -> Result<VideoFrame, MediaError> {
        let mut frame = VideoFrame::empty();
        self.convert(picture, &mut frame)?;
        Ok(frame)
    }

    fn convert(
        &mut self,
        DecodedPicture { pts, av_frame }: &DecodedPicture,
        dst: &mut VideoFrame,
    ) -> Result<(), MediaError> {
        let src_width = av_frame.width();
        let src_height = av_frame.height();
        let allowed = 1..=MAX_CANVAS_DIMENSION;
        if !allowed.contains(&src_width) || !allowed.contains(&src_height) {
            return Err(MediaError::InvalidDimensions {
                width: src_width,
                height: src_height,
            });
        }

        let frame_format = av_frame.format();
        let color_space = match av_frame.color_space() {
            FfSpace::Unspecified => self.default_space,
            other => map_color_space(other),
        };
        let color_range = match av_frame.color_range() {
            FfRange::Unspecified => {
                if is_full_range_format(frame_format) {
                    ColorRange::Full
                } else {
                    self.default_range
                }
            }
            other => map_color_range(other, frame_format),
        };

        let geometry = self.geometry;
        let DisplayGeometry {
            square_width,
            square_height,
            orientation,
        } = geometry;
        let is_planar_420 = matches!(frame_format, Pixel::YUV420P | Pixel::YUVJ420P);
        // Pictures whose size changes mid-stream are scaled too, so all frames match the probe.
        let picture = if is_planar_420 && (src_width, src_height) == (square_width, square_height) {
            av_frame
        } else {
            self.scale(av_frame)?
        };

        let (display_width, display_height) = geometry.display_size();
        dst.ensure_yuv420p_layout(display_width, display_height);
        dst.pts = *pts;
        dst.color_space = color_space;
        dst.color_range = color_range;

        let (width, height) = (square_width as usize, square_height as usize);
        let chroma = (width.div_ceil(2), height.div_ceil(2));
        for (plane, (width, height), dst_plane) in [
            (0, (width, height), &mut dst.y_plane),
            (1, chroma, &mut dst.u_plane),
            (2, chroma, &mut dst.v_plane),
        ] {
            copy_plane_oriented(
                picture.data(plane),
                picture.stride(plane),
                width,
                height,
                orientation,
                dst_plane,
            )?;
        }
        Ok(())
    }

    /// Converts a picture to planar 4:2:0 at the square-pixel size, before any turn.
    fn scale(&mut self, av_frame: &FfVideoFrame) -> Result<&FfVideoFrame, MediaError> {
        let src_format = av_frame.format();
        let (src_width, src_height) = (av_frame.width(), av_frame.height());
        let reusable = self.scaler.take().filter(|scaler| {
            scaler.src_format == src_format
                && scaler.src_width == src_width
                && scaler.src_height == src_height
        });
        let mut scaler = match reusable {
            Some(scaler) => scaler,
            None => {
                // Full-range pictures stay full range, as the frame's `color_range` says.
                let dst_format = if is_full_range_format(src_format) {
                    Pixel::YUVJ420P
                } else {
                    Pixel::YUV420P
                };
                let ctx = ScalingContext::get(
                    src_format,
                    src_width,
                    src_height,
                    dst_format,
                    self.geometry.square_width,
                    self.geometry.square_height,
                    ScalingFlags::BILINEAR,
                )
                .map_err(|err| MediaError::DecodeFailed {
                    message: format!("swscale init failed: {err}"),
                })?;
                CachedScaler {
                    src_format,
                    src_width,
                    src_height,
                    ctx,
                    scratch: FfVideoFrame::new(
                        dst_format,
                        self.geometry.square_width,
                        self.geometry.square_height,
                    ),
                }
            }
        };
        // FFmpeg refuses to allocate very large pictures, which `ffmpeg-next` does not report.
        if scaler.scratch.planes() < 3 {
            return Err(MediaError::InvalidDimensions {
                width: self.geometry.square_width,
                height: self.geometry.square_height,
            });
        }
        scaler
            .ctx
            .run(av_frame, &mut scaler.scratch)
            .map_err(|err| MediaError::DecodeFailed {
                message: format!("swscale conversion failed: {err}"),
            })?;
        Ok(&self.scaler.insert(scaler).scratch)
    }
}

fn extract_frame_rate(stream: &ffmpeg::Stream<'_>) -> FrameRate {
    for candidate in [stream.avg_frame_rate(), stream.rate()] {
        let num = candidate.numerator();
        let den = candidate.denominator();
        if num > 0
            && den > 0
            && let (Ok(n), Ok(d)) = (u32::try_from(num), u32::try_from(den))
            && let Ok(fps) = FrameRate::new(n, d)
        {
            return fps;
        }
    }
    FrameRate::FPS_30
}

fn extract_start_time_ticks(
    ictx: &ffmpeg::format::context::Input,
    stream: &ffmpeg::Stream<'_>,
) -> Result<Ticks, MediaError> {
    let stream_start = stream.start_time();
    let tb = stream.time_base();
    if stream_start != ffmpeg::ffi::AV_NOPTS_VALUE && tb.numerator() > 0 && tb.denominator() > 0 {
        return Ok(Ticks::from_time_base(
            stream_start,
            i64::from(tb.numerator()),
            i64::from(tb.denominator()),
        )?);
    }

    // SAFETY: `ictx` owns a valid, non-null `AVFormatContext` for the duration of this borrow.
    let container_start = unsafe { (*ictx.as_ptr()).start_time };
    if container_start != ffmpeg::ffi::AV_NOPTS_VALUE {
        return Ok(Ticks::from_time_base(
            container_start,
            1,
            i64::from(ffmpeg::ffi::AV_TIME_BASE),
        )?);
    }

    Ok(Ticks::ZERO)
}

fn extract_duration_ticks(
    ictx: &ffmpeg::format::context::Input,
    stream: &ffmpeg::Stream<'_>,
    fps: FrameRate,
) -> Result<Ticks, MediaError> {
    let stream_dur = stream.duration();
    let tb = stream.time_base();
    if stream_dur > 0 && tb.numerator() > 0 && tb.denominator() > 0 {
        return Ok(Ticks::from_time_base(
            stream_dur,
            i64::from(tb.numerator()),
            i64::from(tb.denominator()),
        )?);
    }
    let container_dur = ictx.duration();
    if container_dur > 0 {
        return Ok(Ticks::from_time_base(container_dur, 1, 1_000_000)?);
    }
    let frames = stream.frames();
    if frames > 0 {
        return Ok(fps.frame_to_ticks(frames)?);
    }
    Ok(Ticks::ZERO)
}

fn map_color_space(space: FfSpace) -> ColorSpace {
    match space {
        FfSpace::BT470BG | FfSpace::SMPTE170M => ColorSpace::Bt601,
        _ => ColorSpace::Bt709,
    }
}

fn is_full_range_format(format: Pixel) -> bool {
    matches!(
        format,
        Pixel::YUVJ411P | Pixel::YUVJ420P | Pixel::YUVJ422P | Pixel::YUVJ440P | Pixel::YUVJ444P
    )
}

fn map_color_range(range: FfRange, pixel_format: Pixel) -> ColorRange {
    match range {
        FfRange::JPEG => ColorRange::Full,
        FfRange::MPEG => ColorRange::Limited,
        _ => {
            if is_full_range_format(pixel_format) {
                ColorRange::Full
            } else {
                ColorRange::Limited
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn probe(color_range: ColorRange) -> VideoProbe {
        VideoProbe {
            width: 32,
            height: 16,
            duration: Ticks::ZERO,
            frame_rate: FrameRate::FPS_30,
            is_yuv420p: true,
            color_space: ColorSpace::Bt709,
            color_range,
            codec_name: "test".to_string(),
            frame_count: 1,
        }
    }

    fn solid_frame(format: Pixel, width: u32, height: u32, luma: u8) -> FfVideoFrame {
        ensure_ffmpeg_initialized().expect("ffmpeg");
        let mut frame = FfVideoFrame::new(format, width, height);
        for (plane, value) in [(0, luma), (1, 128), (2, 128)] {
            frame.data_mut(plane).fill(value);
        }
        frame
    }

    fn converted(color_range: ColorRange, av_frame: FfVideoFrame) -> VideoFrame {
        // Coded 16x16 with 2:1 samples.
        let geometry =
            DisplayGeometry::new(16, 16, (2, 1), Default::default()).expect("valid geometry");
        let picture = DecodedPicture {
            pts: Ticks::ZERO,
            av_frame,
        };
        FrameConverter::new(&probe(color_range), geometry)
            .convert_new(&picture)
            .expect("convert")
    }

    #[test]
    fn scaling_to_square_pixels_keeps_the_declared_color_range() {
        for (format, color_range) in [
            (Pixel::YUVJ420P, ColorRange::Full),
            (Pixel::YUVJ422P, ColorRange::Full),
            (Pixel::YUVJ444P, ColorRange::Full),
            (Pixel::YUV420P, ColorRange::Full),
            (Pixel::YUV420P, ColorRange::Limited),
        ] {
            let frame = converted(color_range, solid_frame(format, 16, 16, 250));
            assert_eq!((frame.width, frame.height), (32, 16));
            assert_eq!(frame.color_range, color_range);
            assert!(
                frame.y_plane.iter().all(|luma| luma.abs_diff(250) <= 1),
                "{format:?} {color_range:?}: luma became {}",
                frame.y_plane[0]
            );
        }
    }

    #[test]
    fn pictures_that_change_size_mid_stream_keep_the_probed_size() {
        for (width, height) in [(16, 16), (32, 16), (48, 64), (7, 5)] {
            let frame = converted(
                ColorRange::Limited,
                solid_frame(Pixel::YUV420P, width, height, 90),
            );
            assert_eq!(
                (frame.width, frame.height, frame.y_plane.len()),
                (32, 16, 512),
                "coded {width}x{height}"
            );
        }
    }

    #[test]
    fn tiny_pictures_with_absurd_aspect_ratios_still_convert() {
        for (width, height) in [(1, 1), (2, 2), (3, 2), (1, 16), (2, 16)] {
            for sar in [(100_000, 1), (i32::MAX, 1), (1, i32::MAX)] {
                let geometry = DisplayGeometry::new(width, height, sar, Default::default())
                    .expect("in bounds");
                let picture = DecodedPicture {
                    pts: Ticks::ZERO,
                    av_frame: solid_frame(Pixel::YUV420P, width, height, 90),
                };
                let frame = FrameConverter::new(&probe(ColorRange::Limited), geometry)
                    .convert_new(&picture)
                    .unwrap_or_else(|err| panic!("{width}x{height} at {sar:?}: {err}"));
                assert_eq!((frame.width, frame.height), geometry.display_size());
            }
        }
    }

    #[test]
    fn picture_squeezed_to_a_single_column_still_converts() {
        let geometry =
            DisplayGeometry::new(16, 16, (1, i32::MAX), Default::default()).expect("in bounds");
        let picture = DecodedPicture {
            pts: Ticks::ZERO,
            av_frame: solid_frame(Pixel::YUV420P, 16, 16, 90),
        };
        let frame = FrameConverter::new(&probe(ColorRange::Limited), geometry)
            .convert_new(&picture)
            .expect("convert");
        assert_eq!((frame.width, frame.height), (1, 16));
    }

    #[test]
    fn size_that_ffmpeg_cannot_allocate_is_an_error_and_not_a_panic() {
        let geometry =
            DisplayGeometry::new(16_384, 16_384, (1, 1), Default::default()).expect("in bounds");
        let picture = DecodedPicture {
            pts: Ticks::ZERO,
            av_frame: solid_frame(Pixel::YUV420P, 16, 16, 90),
        };
        let result =
            FrameConverter::new(&probe(ColorRange::Limited), geometry).convert_new(&picture);
        assert!(result.is_err());
    }

    #[test]
    fn late_error_of_one_request_is_not_blamed_on_the_next() {
        let mailbox = SeekMailbox::new();
        mailbox.request_seek(Ticks::ZERO);
        assert!(mailbox.wait_for_work().is_some());
        mailbox.request_seek(Ticks::ZERO);
        mailbox.set_error("first request failed".to_string());
        assert!(mailbox.wait_for_work().is_some());
        assert_eq!(mailbox.last_error(), None);
    }

    #[test]
    fn worker_that_panics_wakes_the_host_after_the_error_is_set() {
        let mailbox = Arc::new(SeekMailbox::new());
        let seen_by_host = Arc::new(Mutex::new(Vec::new()));
        let wakeup: WakeupCallback = {
            let (mailbox, seen_by_host) = (Arc::clone(&mailbox), Arc::clone(&seen_by_host));
            Box::new(move || {
                let error = mailbox.last_error();
                seen_by_host.lock().expect("seen").push(error);
                panic!("a second panic must not abort the process");
            })
        };
        let worker = thread::spawn({
            let mailbox = Arc::clone(&mailbox);
            move || {
                let _exit_guard = WorkerExitGuard {
                    mailbox: &mailbox,
                    wakeup: &wakeup,
                };
                panic!("worker dies on purpose");
            }
        });
        assert!(worker.join().is_err());
        let error = mailbox.last_error();
        assert!(error.is_some());
        assert_eq!(*seen_by_host.lock().expect("seen"), [error]);
    }

    #[test]
    fn worker_that_cannot_open_its_stream_fails_every_request_at_once() {
        let mailbox = SeekMailbox::new();
        mailbox.request_seek(Ticks::ZERO);
        decode_worker_loop(
            Path::new("/nonexistent/clip.mp4"),
            probe(ColorRange::Limited),
            &FrameHandoff::new(),
            &mailbox,
            &(Box::new(|| {}) as WakeupCallback),
        );

        let error = mailbox.last_error().expect("the open error is reported");
        assert!(mailbox.wait_until_settled(Duration::ZERO));
        for request in [SeekMailbox::request_seek, SeekMailbox::request_frame] {
            request(&mailbox, Ticks::ZERO);
            assert_eq!(mailbox.last_error().as_ref(), Some(&error));
            assert!(mailbox.wait_until_settled(Duration::ZERO));
        }
    }
}
