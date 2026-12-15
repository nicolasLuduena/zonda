use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use ffmpeg_next as ffmpeg;
use ffmpeg_next::format::Pixel;
use ffmpeg_next::software::scaling::{Context as ScalingContext, Flags as ScalingFlags};
use ffmpeg_next::util::color::{Range as FfRange, Space as FfSpace};
use ffmpeg_next::util::frame::video::Video as FfVideoFrame;
use zonda_doc::{MAX_CANVAS_DIMENSION, validate_no_traversal};
use zonda_time::{FrameRate, Ticks};

use crate::error::MediaError;
use crate::handoff::{ColorRange, ColorSpace, FrameHandoff, VideoFrame};

static FFMPEG_INIT: OnceLock<Result<(), String>> = OnceLock::new();

/// Opaque UI/host wakeup callback invoked when a decoded frame is published (zero `rune` imports).
pub type WakeupCallback = Box<dyn Fn() + Send + Sync>;

/// Probed container and video stream metadata returned by [`probe_video`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoProbe {
    pub width: u32,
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

    let mut ictx = ffmpeg::format::input(path).map_err(|err| MediaError::OpenFailed {
        path: path.to_path_buf(),
        message: err.to_string(),
    })?;

    let (
        stream_index,
        width,
        height,
        frame_rate,
        duration,
        is_yuv420p,
        color_space,
        color_range,
        codec_name,
        stream_frames,
    ) = {
        let stream = ictx
            .streams()
            .best(ffmpeg::media::Type::Video)
            .ok_or_else(|| MediaError::NoVideoStream {
                path: path.to_path_buf(),
            })?;
        let stream_index = stream.index();
        let stream_frames = stream.frames();

        let context = ffmpeg::codec::context::Context::from_parameters(stream.parameters())
            .map_err(|err| MediaError::OpenFailed {
                path: path.to_path_buf(),
                message: err.to_string(),
            })?;
        let decoder = context.decoder().video().map_err(|err| MediaError::OpenFailed {
            path: path.to_path_buf(),
            message: err.to_string(),
        })?;

        let width = decoder.width();
        let height = decoder.height();
        if width == 0
            || height == 0
            || width > MAX_CANVAS_DIMENSION
            || height > MAX_CANVAS_DIMENSION
        {
            return Err(MediaError::InvalidDimensions { width, height });
        }

        let frame_rate = extract_frame_rate(&stream);
        let duration = extract_duration_ticks(&ictx, &stream, frame_rate)?;
        let pixel_format = decoder.format();
        let is_yuv420p = pixel_format == Pixel::YUV420P;
        let color_space = map_color_space(decoder.color_space());
        let color_range = map_color_range(decoder.color_range(), pixel_format);
        let codec_name = decoder.id().name().to_string();

        (
            stream_index,
            width,
            height,
            frame_rate,
            duration,
            is_yuv420p,
            color_space,
            color_range,
            codec_name,
            stream_frames,
        )
    };

    let frame_count = if stream_frames > 0 {
        u64::try_from(stream_frames).unwrap_or(0)
    } else {
        count_video_packets(&mut ictx, stream_index, duration, frame_rate)
    };

    Ok(VideoProbe {
        width,
        height,
        duration,
        frame_rate,
        is_yuv420p,
        color_space,
        color_range,
        codec_name,
        frame_count,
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
    scaler: Option<CachedScaler>,
    current: Option<VideoFrame>,
    buffered_ahead: VecDeque<VideoFrame>,
    last_decoded_pts: Option<Ticks>,
    at_eof: bool,
    seek_count: u64,
    decoded_frame_count: u64,
}

impl VideoDecoderSession {
    /// Opens `path` read-only and prepares the FFmpeg video decoder for repeated timestamp queries.
    pub fn open(path: &Path) -> Result<Self, MediaError> {
        let probe = probe_video(path)?;
        let ictx = ffmpeg::format::input(path).map_err(|err| MediaError::OpenFailed {
            path: path.to_path_buf(),
            message: err.to_string(),
        })?;
        let (video_stream_idx, time_base, stream_start_ticks, decoder) = {
            let stream = ictx
                .streams()
                .best(ffmpeg::media::Type::Video)
                .ok_or_else(|| MediaError::NoVideoStream {
                    path: path.to_path_buf(),
                })?;
            let stream_index = stream.index();
            let tb = stream.time_base();
            let start_ticks = extract_start_time_ticks(&ictx, &stream)?;
            let codec_ctx =
                ffmpeg::codec::context::Context::from_parameters(stream.parameters()).map_err(
                    |err| MediaError::OpenFailed {
                        path: path.to_path_buf(),
                        message: err.to_string(),
                    },
                )?;
            let dec = codec_ctx.decoder().video().map_err(|err| MediaError::OpenFailed {
                path: path.to_path_buf(),
                message: err.to_string(),
            })?;
            (stream_index, tb, start_ticks, dec)
        };
        Ok(Self {
            probe,
            ictx,
            video_stream_idx,
            time_base,
            stream_start_ticks,
            decoder,
            scaler: None,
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
                        return Ok(cur.clone());
                    }
                    // If the next decoded frame overshoots `target`, `cur` is exact (cur.pts <= target < next.pts).
                    if self
                        .buffered_ahead
                        .front()
                        .is_some_and(|next| next.pts > target)
                    {
                        return Ok(cur.clone());
                    }
                    // At EOF with no buffered frames ahead, hold the final frame of the stream.
                    if self.at_eof {
                        return Ok(cur.clone());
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

        if let Some(cur) = self.current.as_ref() {
            Ok(cur.clone())
        } else if let Some(first) = self.buffered_ahead.pop_front() {
            // If every frame in the stream had PTS > target (e.g., stream starts after target),
            // match `decode_frame_at` by returning the first decodable frame.
            let out = first.clone();
            self.current = Some(first);
            Ok(out)
        } else {
            Err(MediaError::DecodeFailed {
                message: "stream produced no decodable video frames".to_string(),
            })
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
            &self.probe,
            &mut self.scaler,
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
                &self.probe,
                &mut self.scaler,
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
                &self.probe,
                &mut self.scaler,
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

#[allow(clippy::too_many_arguments)]
fn drain_session_frames(
    decoder: &mut ffmpeg::decoder::Video,
    decoded: &mut FfVideoFrame,
    tb_num: i64,
    tb_den: i64,
    stream_start_ticks: Ticks,
    frame_step: Ticks,
    probe: &VideoProbe,
    scaler: &mut Option<CachedScaler>,
    target: Ticks,
    current: &mut Option<VideoFrame>,
    buffered_ahead: &mut VecDeque<VideoFrame>,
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

        if current.is_none() || pts_ticks <= target {
            let mut slot = current.take().unwrap_or_else(VideoFrame::empty);
            copy_av_frame_to_yuv420p(
                decoded,
                &mut slot,
                scaler,
                probe.color_space,
                probe.color_range,
                pts_ticks,
            )?;
            let first_overshot = pts_ticks > target;
            *current = Some(slot);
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
            let mut overshoot = VideoFrame::empty();
            copy_av_frame_to_yuv420p(
                decoded,
                &mut overshoot,
                scaler,
                probe.color_space,
                probe.color_range,
                pts_ticks,
            )?;
            buffered_ahead.push_back(overshoot);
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
            }),
            condvar: Condvar::new(),
        }
    }

    fn request(&self, target: Ticks, kind: DecodeRequestKind) {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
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

    fn last_error(&self) -> Option<String> {
        let guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.last_error.clone()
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
                    path_buf,
                    worker_probe,
                    worker_handoff,
                    worker_mailbox,
                    wakeup,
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
    pub fn last_error(&self) -> Option<String> {
        self.mailbox.last_error()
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

struct CachedScaler {
    src_format: Pixel,
    width: u32,
    height: u32,
    ctx: ScalingContext,
    scratch: FfVideoFrame,
}

fn copy_video_frame_into(src: &VideoFrame, dst: &mut VideoFrame) {
    dst.ensure_yuv420p_layout(src.width, src.height);
    dst.pts = src.pts;
    dst.color_space = src.color_space;
    dst.color_range = src.color_range;
    if dst.y_plane.len() == src.y_plane.len() {
        dst.y_plane.copy_from_slice(&src.y_plane);
    }
    if dst.u_plane.len() == src.u_plane.len() {
        dst.u_plane.copy_from_slice(&src.u_plane);
    }
    if dst.v_plane.len() == src.v_plane.len() {
        dst.v_plane.copy_from_slice(&src.v_plane);
    }
}

struct WorkerDecodeState {
    scaler: Option<CachedScaler>,
    current: Option<VideoFrame>,
    buffered_ahead: VecDeque<VideoFrame>,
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
            scaler: None,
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

fn decode_worker_loop(
    path: PathBuf,
    probe: VideoProbe,
    handoff: Arc<FrameHandoff>,
    mailbox: Arc<SeekMailbox>,
    wakeup: WakeupCallback,
) {
    let mut ictx = match ffmpeg::format::input(&path) {
        Ok(ctx) => ctx,
        Err(err) => {
            mailbox.set_error(format!("open failed: {err}"));
            wakeup();
            return;
        }
    };

    let (video_stream_idx, time_base, stream_start_ticks, mut decoder) = {
        let Some(stream) = ictx.streams().best(ffmpeg::media::Type::Video) else {
            mailbox.set_error("no video stream found".to_string());
            wakeup();
            return;
        };
        let stream_index = stream.index();
        let tb = stream.time_base();
        let start_ticks = match extract_start_time_ticks(&ictx, &stream) {
            Ok(t) => t,
            Err(err) => {
                mailbox.set_error(format!("start time extraction failed: {err}"));
                wakeup();
                return;
            }
        };
        let codec_ctx = match ffmpeg::codec::context::Context::from_parameters(stream.parameters()) {
            Ok(c) => c,
            Err(err) => {
                mailbox.set_error(format!("codec context failed: {err}"));
                wakeup();
                return;
            }
        };
        let dec = match codec_ctx.decoder().video() {
            Ok(d) => d,
            Err(err) => {
                mailbox.set_error(format!("video decoder open failed: {err}"));
                wakeup();
                return;
            }
        };
        (stream_index, tb, start_ticks, dec)
    };

    let mut state = WorkerDecodeState::new();

    while let Some((target, kind)) = mailbox.wait_for_work() {
        match decode_worker_target(
            &mut ictx,
            video_stream_idx,
            &mut decoder,
            time_base,
            stream_start_ticks,
            &probe,
            &mut state,
            target,
            &mailbox,
        ) {
            Ok(SeekOutcome::Decoded) => {
                if let Some(cur) = state.current.as_ref() {
                    let suppress_duplicate = kind == DecodeRequestKind::Playback
                        && state.last_published_pts == Some(cur.pts);
                    if !suppress_duplicate {
                        let mut out_frame = handoff.checkout_write_buffer();
                        copy_video_frame_into(cur, &mut out_frame);
                        let _ = handoff.publish(out_frame);
                        state.last_published_pts = Some(cur.pts);
                        wakeup();
                    }
                }
            }
            Ok(SeekOutcome::Preempted) => {
                // Keep `state` intact: frames were only consumed via `drain_session_frames` and
                // preemption is checked before pulling the next packet, so `current`/`buffered_ahead`
                // and `needs_resync` still match the exact demuxer/decoder position.
            }
            Err(err) => {
                state.reset_stream_state();
                state.needs_resync = true;
                mailbox.set_error(err.to_string());
                wakeup();
            }
        }
    }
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
        probe,
        &mut state.scaler,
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
                probe,
                &mut state.scaler,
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
            probe,
            &mut state.scaler,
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

fn copy_av_frame_to_yuv420p(
    av_frame: &FfVideoFrame,
    dst: &mut VideoFrame,
    scaler: &mut Option<CachedScaler>,
    default_space: ColorSpace,
    default_range: ColorRange,
    pts: Ticks,
) -> Result<(), MediaError> {
    let width = av_frame.width();
    let height = av_frame.height();
    if width == 0
        || height == 0
        || width > MAX_CANVAS_DIMENSION
        || height > MAX_CANVAS_DIMENSION
    {
        return Err(MediaError::InvalidDimensions { width, height });
    }

    let frame_format = av_frame.format();
    let color_space = match av_frame.color_space() {
        FfSpace::Unspecified => default_space,
        other => map_color_space(other),
    };
    let color_range = match av_frame.color_range() {
        FfRange::Unspecified => {
            if frame_format == Pixel::YUVJ420P {
                ColorRange::Full
            } else {
                default_range
            }
        }
        other => map_color_range(other, frame_format),
    };

    dst.ensure_yuv420p_layout(width, height);
    dst.pts = pts;
    dst.color_space = color_space;
    dst.color_range = color_range;

    if frame_format == Pixel::YUV420P || frame_format == Pixel::YUVJ420P {
        copy_planar_yuv420p_fast_path(av_frame, dst)?;
    } else {
        let needs_new = scaler.as_ref().is_none_or(|s| {
            s.src_format != frame_format || s.width != width || s.height != height
        });
        if needs_new {
            let ctx = ScalingContext::get(
                frame_format,
                width,
                height,
                Pixel::YUV420P,
                width,
                height,
                ScalingFlags::BILINEAR,
            )
            .map_err(|err| MediaError::DecodeFailed {
                message: format!("swscale init failed: {err}"),
            })?;
            *scaler = Some(CachedScaler {
                src_format: frame_format,
                width,
                height,
                ctx,
                scratch: FfVideoFrame::empty(),
            });
        }
        let Some(active_scaler) = scaler.as_mut() else {
            return Err(MediaError::DecodeFailed {
                message: "swscale context unavailable".to_string(),
            });
        };
        active_scaler
            .ctx
            .run(av_frame, &mut active_scaler.scratch)
            .map_err(|err| MediaError::DecodeFailed {
                message: format!("swscale conversion failed: {err}"),
            })?;
        copy_planar_yuv420p_fast_path(&active_scaler.scratch, dst)?;
    }

    Ok(())
}

fn copy_planar_yuv420p_fast_path(
    src: &FfVideoFrame,
    dst: &mut VideoFrame,
) -> Result<(), MediaError> {
    let w = dst.width as usize;
    let h = dst.height as usize;
    let uv_w = dst.width.div_ceil(2) as usize;
    let uv_h = dst.height.div_ceil(2) as usize;

    copy_plane_rows(src.data(0), src.stride(0), w, h, &mut dst.y_plane)?;
    copy_plane_rows(src.data(1), src.stride(1), uv_w, uv_h, &mut dst.u_plane)?;
    copy_plane_rows(src.data(2), src.stride(2), uv_w, uv_h, &mut dst.v_plane)?;
    Ok(())
}

fn copy_plane_rows(
    src: &[u8],
    src_stride: usize,
    row_width: usize,
    rows: usize,
    dst: &mut [u8],
) -> Result<(), MediaError> {
    if src_stride < row_width {
        return Err(MediaError::DecodeFailed {
            message: format!("invalid plane stride {src_stride} < width {row_width}"),
        });
    }
    for row in 0..rows {
        let src_start = row
            .checked_mul(src_stride)
            .ok_or_else(|| MediaError::DecodeFailed {
                message: "plane stride arithmetic overflow".to_string(),
            })?;
        let src_end = src_start
            .checked_add(row_width)
            .ok_or_else(|| MediaError::DecodeFailed {
                message: "plane row end overflow".to_string(),
            })?;
        let dst_start = row
            .checked_mul(row_width)
            .ok_or_else(|| MediaError::DecodeFailed {
                message: "destination plane arithmetic overflow".to_string(),
            })?;
        let dst_end = dst_start
            .checked_add(row_width)
            .ok_or_else(|| MediaError::DecodeFailed {
                message: "destination plane row end overflow".to_string(),
            })?;

        let src_slice = src
            .get(src_start..src_end)
            .ok_or_else(|| MediaError::DecodeFailed {
                message: "source AVFrame plane buffer shorter than expected".to_string(),
            })?;
        let dst_slice = dst
            .get_mut(dst_start..dst_end)
            .ok_or_else(|| MediaError::DecodeFailed {
                message: "destination VideoFrame plane buffer shorter than expected".to_string(),
            })?;
        dst_slice.copy_from_slice(src_slice);
    }
    Ok(())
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

fn map_color_range(range: FfRange, pixel_format: Pixel) -> ColorRange {
    match range {
        FfRange::JPEG => ColorRange::Full,
        FfRange::MPEG => ColorRange::Limited,
        _ => {
            if pixel_format == Pixel::YUVJ420P {
                ColorRange::Full
            } else {
                ColorRange::Limited
            }
        }
    }
}
