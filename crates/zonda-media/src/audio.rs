use std::collections::HashMap;
use std::path::{Path, PathBuf};

use ffmpeg_next as ffmpeg;
use ffmpeg_next::ChannelLayout;
use ffmpeg_next::format::sample::{Sample, Type as SampleType};
use ffmpeg_next::software::resampling::Context as ResamplingContext;
use ffmpeg_next::util::frame::audio::Audio as FfAudioFrame;
use zonda_doc::{
    DocError, EvaluatedAudioPlan, Project, resolve_smart_media_path, validate_no_traversal,
};
use zonda_time::{Rational, TICKS_PER_SECOND, Ticks, TimeError};

pub use crate::audio_extract::{
    AudioExtractReport, MAX_EXTRACTED_AUDIO_BYTES, WHISPER_AUDIO_CHANNELS,
    WHISPER_AUDIO_SAMPLE_RATE, extract_audio_to_wav_with_limit,
};
use crate::decode::ensure_ffmpeg_initialized;
use crate::error::MediaError;

/// Decodes the best audio stream of `source_path` read-only via `ffmpeg-next`, resamples to
/// 16 kHz mono signed 16-bit PCM, and writes a standard RIFF/WAVE file atomically to
/// `output_wav_path` without mutating `source_path`.
pub fn extract_audio_to_wav(
    source_path: &Path,
    output_wav_path: &Path,
) -> Result<AudioExtractReport, MediaError> {
    extract_audio_to_wav_with_limit(source_path, output_wav_path, MAX_EXTRACTED_AUDIO_BYTES)
}

/// Canonical target audio sample rate for mixing and AAC export (`48_000 Hz`).
///
/// Divides `TICKS_PER_SECOND` (`705_600_000 / 48_000 = 14_700`) with zero remainder.
pub const TARGET_AUDIO_SAMPLE_RATE: u32 = 48_000;

/// Canonical target audio channel count for mixing and AAC export (stereo).
pub const TARGET_AUDIO_CHANNELS: u16 = 2;

/// Maximum per-channel sample frames accepted in a single in-memory PCM mix buffer
/// (10 minutes at 48 kHz = 28,800,000 stereo frames), checked before allocation.
pub const MAX_AUDIO_MIX_SAMPLES: u64 = 48_000 * 600;

const MAX_PROBE_AUDIO_PACKETS: u64 = 1_000_000;
const MAX_RESAMPLER_FLUSH_ITERATIONS: usize = 64;
const AUDIO_SEEK_PREROLL_MS: i64 = 100;
const AUDIO_DECODE_STOP_MARGIN_FRAMES: i64 = 64;

/// Probed audio stream metadata returned by [`probe_audio`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioProbe {
    pub sample_rate: u32,
    pub channels: u16,
    pub duration: Ticks,
    /// Canonical lowercase FFmpeg codec identifier name (for example `"aac"`, `"pcm_s16le"`).
    pub codec_name: String,
    pub bit_rate: u64,
}

/// Decoded or mixed interleaved stereo `f32` PCM buffer (`[L0, R0, L1, R1, ...]`).
///
/// Samples are guaranteed finite and bounded within `[-1.0, 1.0]`.
#[derive(Debug, Clone, PartialEq)]
pub struct StereoPcmBuffer {
    pub sample_rate: u32,
    pub samples: Vec<f32>,
}

impl StereoPcmBuffer {
    /// Allocates an exact silence stereo PCM buffer of `frame_count` stereo frames.
    pub fn new_silence(sample_rate: u32, frame_count: usize) -> Result<Self, MediaError> {
        if sample_rate == 0 {
            return Err(MediaError::EncodeFailed {
                message: "audio sample_rate must be greater than zero".to_string(),
            });
        }
        let frames_u64 = u64::try_from(frame_count).map_err(|_| MediaError::EncodeFailed {
            message: "audio frame count overflows u64".to_string(),
        })?;
        if frames_u64 > MAX_AUDIO_MIX_SAMPLES {
            return Err(MediaError::EncodeFailed {
                message: format!(
                    "audio frame count {frames_u64} exceeds maximum supported limit ({MAX_AUDIO_MIX_SAMPLES})"
                ),
            });
        }
        let total_samples = frame_count
            .checked_mul(usize::from(TARGET_AUDIO_CHANNELS))
            .ok_or_else(|| MediaError::EncodeFailed {
                message: "audio buffer sample count overflow".to_string(),
            })?;
        Ok(Self {
            sample_rate,
            samples: vec![0.0_f32; total_samples],
        })
    }

    /// Number of stereo frames (`samples.len() / 2`).
    pub fn frame_count(&self) -> usize {
        self.samples.len() / usize::from(TARGET_AUDIO_CHANNELS)
    }

    /// Exact duration of this buffer in `zonda-time` [`Ticks`].
    pub fn duration(&self) -> Result<Ticks, MediaError> {
        let frames = u64::try_from(self.frame_count()).map_err(|_| TimeError::Overflow)?;
        sample_to_ticks(frames, self.sample_rate)
    }

    /// Computes RMS energy across both stereo channels over the half-open `[start, end)` tick span.
    pub fn rms_in_range(&self, start: Ticks, end: Ticks) -> Result<f64, MediaError> {
        if start < Ticks::ZERO || end < start {
            return Err(MediaError::Time(TimeError::InvalidRange { start, end }));
        }
        if start == end || self.samples.is_empty() {
            return Ok(0.0);
        }
        let total_frames = self.frame_count();
        let start_frame = usize::try_from(ticks_to_sample_floor(start, self.sample_rate)?)
            .unwrap_or(total_frames)
            .min(total_frames);
        let end_frame = usize::try_from(ticks_to_sample_floor(end, self.sample_rate)?)
            .unwrap_or(total_frames)
            .min(total_frames);
        if end_frame <= start_frame {
            return Ok(0.0);
        }

        let start_idx = start_frame.saturating_mul(2);
        let end_idx = end_frame.saturating_mul(2);
        let Some(slice) = self.samples.get(start_idx..end_idx) else {
            return Ok(0.0);
        };
        if slice.is_empty() {
            return Ok(0.0);
        }

        let mut sum_sq: f64 = 0.0;
        for &sample in slice {
            let v = if sample.is_finite() {
                f64::from(sample)
            } else {
                0.0
            };
            sum_sq += v * v;
        }
        Ok((sum_sq / (slice.len() as f64)).sqrt())
    }

    /// Maximum absolute finite sample amplitude in this buffer.
    pub fn peak_abs(&self) -> f32 {
        self.samples
            .iter()
            .copied()
            .filter(|s| s.is_finite())
            .map(f32::abs)
            .fold(0.0_f32, f32::max)
    }
}

/// Pure in-memory audio clip placement input for [`mix_pcm_clips`].
#[derive(Debug, Clone, Copy)]
pub struct PcmMixClip<'a> {
    pub pcm: &'a StereoPcmBuffer,
    pub timeline_in: Ticks,
    pub duration: Ticks,
    pub source_in: Ticks,
    pub playback_rate: Rational,
    pub gain: f32,
}

/// Converts a non-negative `zonda-time` tick timestamp into an exact integer sample frame index
/// using `i128` floor division (`floor(ticks * sample_rate / TICKS_PER_SECOND)`).
pub fn ticks_to_sample_floor(ticks: Ticks, sample_rate: u32) -> Result<u64, MediaError> {
    if sample_rate == 0 {
        return Err(MediaError::Time(TimeError::ZeroDenominator));
    }
    if ticks < Ticks::ZERO {
        return Err(MediaError::Time(TimeError::NegativeDuration {
            duration: ticks,
        }));
    }
    let numerator = i128::from(ticks.as_i64())
        .checked_mul(i128::from(sample_rate))
        .ok_or(TimeError::Overflow)?;
    let denominator = i128::from(TICKS_PER_SECOND);
    let samples = numerator / denominator;
    u64::try_from(samples).map_err(|_| MediaError::Time(TimeError::Overflow))
}

/// Converts a non-negative `zonda-time` tick duration into an exact integer sample frame count
/// using `i128` ceiling division (`ceil(ticks * sample_rate / TICKS_PER_SECOND)`).
pub fn ticks_to_sample_ceil(ticks: Ticks, sample_rate: u32) -> Result<u64, MediaError> {
    if sample_rate == 0 {
        return Err(MediaError::Time(TimeError::ZeroDenominator));
    }
    if ticks < Ticks::ZERO {
        return Err(MediaError::Time(TimeError::NegativeDuration {
            duration: ticks,
        }));
    }
    let numerator = i128::from(ticks.as_i64())
        .checked_mul(i128::from(sample_rate))
        .ok_or(TimeError::Overflow)?;
    let denominator = i128::from(TICKS_PER_SECOND);
    let denom_minus_one = denominator.checked_sub(1).ok_or(TimeError::Overflow)?;
    let samples = numerator
        .checked_add(denom_minus_one)
        .ok_or(TimeError::Overflow)?
        / denominator;
    u64::try_from(samples).map_err(|_| MediaError::Time(TimeError::Overflow))
}

/// Converts a zero-based sample frame index at `sample_rate` into exact `zonda-time` [`Ticks`].
pub fn sample_to_ticks(sample_index: u64, sample_rate: u32) -> Result<Ticks, MediaError> {
    if sample_rate == 0 {
        return Err(MediaError::Time(TimeError::ZeroDenominator));
    }
    let numerator = i128::from(sample_index)
        .checked_mul(i128::from(TICKS_PER_SECOND))
        .ok_or(TimeError::Overflow)?;
    let denominator = i128::from(sample_rate);
    let half = denominator / 2;
    let ticks = numerator
        .checked_add(half)
        .ok_or(TimeError::Overflow)?
        / denominator;
    i64::try_from(ticks)
        .map(Ticks::new)
        .map_err(|_| MediaError::Time(TimeError::Overflow))
}

/// Probes an audio or A/V container file's best audio stream metadata without mutating disk state.
pub fn probe_audio(path: &Path) -> Result<AudioProbe, MediaError> {
    validate_no_traversal(path)?;
    ensure_ffmpeg_initialized()?;

    let meta = std::fs::metadata(path).map_err(|source| MediaError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if !meta.is_file() || meta.len() == 0 {
        return Err(MediaError::OpenFailed {
            path: path.to_path_buf(),
            message: "expected a non-empty regular audio media file".to_string(),
        });
    }

    let mut ictx = ffmpeg::format::input(path).map_err(|err| MediaError::OpenFailed {
        path: path.to_path_buf(),
        message: err.to_string(),
    })?;

    let (stream_index, time_base, sample_rate, channels, codec_name, bit_rate, header_duration) = {
        let stream = ictx
            .streams()
            .best(ffmpeg::media::Type::Audio)
            .ok_or_else(|| MediaError::NoAudioStream {
                path: path.to_path_buf(),
            })?;
        let stream_index = stream.index();
        let time_base = stream.time_base();

        let context = ffmpeg::codec::context::Context::from_parameters(stream.parameters())
            .map_err(|err| MediaError::OpenFailed {
                path: path.to_path_buf(),
                message: err.to_string(),
            })?;
        let decoder = context
            .decoder()
            .audio()
            .map_err(|err| MediaError::OpenFailed {
                path: path.to_path_buf(),
                message: err.to_string(),
            })?;

        let sample_rate = decoder.rate();
        let channels = decoder.channels();
        if sample_rate == 0 || channels == 0 {
            return Err(MediaError::UnsupportedFormat {
                path: path.to_path_buf(),
                reason: "audio stream has zero sample rate or channel count",
            });
        }

        let codec_name = decoder.id().name().to_string();
        let bit_rate = u64::try_from(decoder.bit_rate()).unwrap_or(0);
        let header_duration = extract_audio_duration_ticks(&ictx, &stream)?;
        (
            stream_index,
            time_base,
            sample_rate,
            channels,
            codec_name,
            bit_rate,
            header_duration,
        )
    };

    let duration = if header_duration > Ticks::ZERO {
        header_duration
    } else {
        scan_audio_packet_duration(&mut ictx, stream_index, time_base)?
    };

    Ok(AudioProbe {
        sample_rate,
        channels,
        duration,
        codec_name,
        bit_rate,
    })
}

/// Decodes and resamples an audio or A/V file's best audio stream into a 48 kHz interleaved
/// stereo `f32` [`StereoPcmBuffer`] without mutating the source file on disk.
pub fn decode_audio_pcm_48k_stereo(path: &Path) -> Result<StereoPcmBuffer, MediaError> {
    decode_audio_window_48k_stereo(path, 0, None)
}

/// Decodes and resamples only the half-open `[source_in, source_in + source_duration)` range of
/// an audio or A/V file's best audio stream into a 48 kHz interleaved stereo `f32`
/// [`StereoPcmBuffer`], seeking near `source_in` so multi-minute files do not decode from `t = 0`.
pub fn decode_audio_pcm_range_48k_stereo(
    path: &Path,
    source_in: Ticks,
    source_duration: Ticks,
) -> Result<StereoPcmBuffer, MediaError> {
    if source_in < Ticks::ZERO {
        return Err(MediaError::Time(TimeError::NegativeDuration {
            duration: source_in,
        }));
    }
    if source_duration <= Ticks::ZERO {
        return Err(MediaError::Time(TimeError::NegativeDuration {
            duration: source_duration,
        }));
    }
    let window_start = ticks_to_sample_floor(source_in, TARGET_AUDIO_SAMPLE_RATE)?;
    let end_ticks = source_in.checked_add(source_duration)?;
    let window_end = ticks_to_sample_ceil(end_ticks, TARGET_AUDIO_SAMPLE_RATE)?;
    decode_audio_window_48k_stereo(path, window_start, Some(window_end))
}

/// Decodes and resamples only the `[window_start, window_end)` 48 kHz stereo sample frame window
/// of `path`'s best audio stream (or until EOF when `window_end` is `None`), seeking near
/// `window_start` with a short pre-roll when `window_start > 0` and enforcing
/// `MAX_AUDIO_MIX_SAMPLES` on the window size rather than the full source file length.
fn decode_audio_window_48k_stereo(
    path: &Path,
    window_start: u64,
    window_end: Option<u64>,
) -> Result<StereoPcmBuffer, MediaError> {
    validate_no_traversal(path)?;
    ensure_ffmpeg_initialized()?;

    if let Some(end) = window_end {
        if end < window_start {
            return Err(MediaError::EncodeFailed {
                message: format!("invalid audio decode window [{window_start}, {end})"),
            });
        }
        let window_frames = end.saturating_sub(window_start);
        if window_frames > MAX_AUDIO_MIX_SAMPLES {
            return Err(MediaError::DecodeFailed {
                message: format!(
                    "requested audio window ({window_frames} frames) exceeds maximum supported limit ({MAX_AUDIO_MIX_SAMPLES} frames)"
                ),
            });
        }
    }

    let meta = std::fs::metadata(path).map_err(|source| MediaError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if !meta.is_file() || meta.len() == 0 {
        return Err(MediaError::OpenFailed {
            path: path.to_path_buf(),
            message: "expected a non-empty regular audio media file".to_string(),
        });
    }

    let mut ictx = ffmpeg::format::input(path).map_err(|err| MediaError::OpenFailed {
        path: path.to_path_buf(),
        message: err.to_string(),
    })?;

    let (audio_stream_idx, time_base, stream_start_ticks, mut decoder, src_rate, src_channels) = {
        let stream = ictx
            .streams()
            .best(ffmpeg::media::Type::Audio)
            .ok_or_else(|| MediaError::NoAudioStream {
                path: path.to_path_buf(),
            })?;
        let idx = stream.index();
        let tb = stream.time_base();
        let start_ticks = extract_audio_stream_start_ticks(&ictx, &stream)?;
        let context = ffmpeg::codec::context::Context::from_parameters(stream.parameters())
            .map_err(|err| MediaError::OpenFailed {
                path: path.to_path_buf(),
                message: err.to_string(),
            })?;
        let dec = context
            .decoder()
            .audio()
            .map_err(|err| MediaError::OpenFailed {
                path: path.to_path_buf(),
                message: err.to_string(),
            })?;
        let rate = dec.rate();
        let channels = dec.channels();
        if rate == 0 || channels == 0 {
            return Err(MediaError::UnsupportedFormat {
                path: path.to_path_buf(),
                reason: "audio stream has zero sample rate or channel count",
            });
        }
        (idx, tb, start_ticks, dec, rate, channels)
    };

    if window_end == Some(window_start) {
        return Ok(StereoPcmBuffer {
            sample_rate: TARGET_AUDIO_SAMPLE_RATE,
            samples: Vec::new(),
        });
    }

    let mut seeked = false;
    if window_start > 0 {
        let target_ticks = sample_to_ticks(window_start, TARGET_AUDIO_SAMPLE_RATE)?;
        let preroll = Ticks::from_millis(AUDIO_SEEK_PREROLL_MS)?;
        let seek_rel = Ticks::new(target_ticks.as_i64().saturating_sub(preroll.as_i64()).max(0));
        if seek_rel > Ticks::ZERO {
            let abs_seek = stream_start_ticks.checked_add(seek_rel)?;
            let seek_us = abs_seek.to_time_base(1, i64::from(ffmpeg::ffi::AV_TIME_BASE))?;
            if ictx.seek(seek_us, ..seek_us).is_ok() {
                decoder.flush();
                seeked = true;
            }
        }
    }

    let decode_pass = run_audio_decode_window_pass(
        &mut ictx,
        audio_stream_idx,
        time_base,
        stream_start_ticks,
        &mut decoder,
        src_channels,
        src_rate,
        window_start,
        window_end,
        seeked,
    )?;

    match decode_pass {
        WindowDecodePass::Completed(samples) => Ok(StereoPcmBuffer {
            sample_rate: TARGET_AUDIO_SAMPLE_RATE,
            samples,
        }),
        WindowDecodePass::SeekOvershotOrUnanchored => {
            // Re-seek cleanly to the beginning and stream forward, discarding frames before
            // `window_start` in O(1) memory so only the requested window is stored.
            let start_us = stream_start_ticks.to_time_base(1, i64::from(ffmpeg::ffi::AV_TIME_BASE))?;
            if ictx.seek(start_us, ..start_us).is_err() && ictx.seek(0, ..).is_err() {
                // Re-open the container from scratch if seeking back to 0 is unsupported.
                let mut fresh_ictx =
                    ffmpeg::format::input(path).map_err(|err| MediaError::OpenFailed {
                        path: path.to_path_buf(),
                        message: err.to_string(),
                    })?;
                let mut fresh_decoder = {
                    let stream = fresh_ictx
                        .streams()
                        .best(ffmpeg::media::Type::Audio)
                        .ok_or_else(|| MediaError::NoAudioStream {
                            path: path.to_path_buf(),
                        })?;
                    let context =
                        ffmpeg::codec::context::Context::from_parameters(stream.parameters())
                            .map_err(|err| MediaError::OpenFailed {
                                path: path.to_path_buf(),
                                message: err.to_string(),
                            })?;
                    context
                        .decoder()
                        .audio()
                        .map_err(|err| MediaError::OpenFailed {
                            path: path.to_path_buf(),
                            message: err.to_string(),
                        })?
                };
                match run_audio_decode_window_pass(
                    &mut fresh_ictx,
                    audio_stream_idx,
                    time_base,
                    stream_start_ticks,
                    &mut fresh_decoder,
                    src_channels,
                    src_rate,
                    window_start,
                    window_end,
                    false,
                )? {
                    WindowDecodePass::Completed(samples) => Ok(StereoPcmBuffer {
                        sample_rate: TARGET_AUDIO_SAMPLE_RATE,
                        samples,
                    }),
                    WindowDecodePass::SeekOvershotOrUnanchored => Err(MediaError::DecodeFailed {
                        message: "audio stream failed to anchor after fallback reopen".to_string(),
                    }),
                }
            } else {
                decoder.flush();
                match run_audio_decode_window_pass(
                    &mut ictx,
                    audio_stream_idx,
                    time_base,
                    stream_start_ticks,
                    &mut decoder,
                    src_channels,
                    src_rate,
                    window_start,
                    window_end,
                    false,
                )? {
                    WindowDecodePass::Completed(samples) => Ok(StereoPcmBuffer {
                        sample_rate: TARGET_AUDIO_SAMPLE_RATE,
                        samples,
                    }),
                    WindowDecodePass::SeekOvershotOrUnanchored => Err(MediaError::DecodeFailed {
                        message: "audio stream failed to anchor after fallback seek".to_string(),
                    }),
                }
            }
        }
    }
}

enum WindowDecodePass {
    Completed(Vec<f32>),
    SeekOvershotOrUnanchored,
}

#[allow(clippy::too_many_arguments)]
fn run_audio_decode_window_pass(
    ictx: &mut ffmpeg::format::context::Input,
    audio_stream_idx: usize,
    time_base: ffmpeg::Rational,
    stream_start_ticks: Ticks,
    decoder: &mut ffmpeg::decoder::Audio,
    src_channels: u16,
    src_rate: u32,
    window_start: u64,
    window_end: Option<u64>,
    seeked: bool,
) -> Result<WindowDecodePass, MediaError> {
    let mut resampler: Option<ResamplingContext> = None;
    let max_window_frames = window_end
        .map(|end| end.saturating_sub(window_start))
        .unwrap_or(MAX_AUDIO_MIX_SAMPLES)
        .min(MAX_AUDIO_MIX_SAMPLES);
    let max_interleaved_samples = usize::try_from(max_window_frames)
        .unwrap_or(usize::MAX / 2)
        .saturating_mul(usize::from(TARGET_AUDIO_CHANNELS));
    let mut out_samples: Vec<f32> = Vec::new();
    let mut decoded = FfAudioFrame::empty();
    let mut decoded_any_frame = false;
    let mut saw_packet_error = false;
    let mut cursor_48k: Option<i64> = if seeked { None } else { Some(0) };
    let stop_at_48k = window_end.and_then(|end| {
        i64::try_from(end)
            .ok()
            .map(|e| e.saturating_add(AUDIO_DECODE_STOP_MARGIN_FRAMES))
    });
    let mut reached_window_end = false;

    for (stream, packet) in ictx.packets() {
        if stream.index() != audio_stream_idx {
            continue;
        }
        if decoder.send_packet(&packet).is_err() {
            saw_packet_error = true;
            continue;
        }
        match drain_decoded_audio_frames(
            decoder,
            &mut decoded,
            &mut resampler,
            src_channels,
            src_rate,
            time_base,
            stream_start_ticks,
            window_start,
            window_end,
            seeked,
            &mut cursor_48k,
            max_interleaved_samples,
            &mut out_samples,
        )? {
            DrainStatus::NeedFallbackSeek => {
                return Ok(WindowDecodePass::SeekOvershotOrUnanchored);
            }
            DrainStatus::Progress(any) => {
                if any {
                    decoded_any_frame = true;
                }
            }
        }
        if let (Some(cursor), Some(stop_at)) = (cursor_48k, stop_at_48k)
            && cursor >= stop_at
        {
            reached_window_end = true;
            break;
        }
    }

    if !reached_window_end {
        let _ = decoder.send_eof();
        match drain_decoded_audio_frames(
            decoder,
            &mut decoded,
            &mut resampler,
            src_channels,
            src_rate,
            time_base,
            stream_start_ticks,
            window_start,
            window_end,
            seeked,
            &mut cursor_48k,
            max_interleaved_samples,
            &mut out_samples,
        )? {
            DrainStatus::NeedFallbackSeek => {
                return Ok(WindowDecodePass::SeekOvershotOrUnanchored);
            }
            DrainStatus::Progress(any) => {
                if any {
                    decoded_any_frame = true;
                }
            }
        }

        // Flush any remaining FIR resampler tail samples once at EOF.
        if let Some(resampler) = resampler.as_mut() {
            let mut cursor = cursor_48k.unwrap_or(0);
            flush_resampler_tail(
                resampler,
                window_start,
                window_end,
                &mut cursor,
                max_interleaved_samples,
                &mut out_samples,
            )?;
        }
    }

    if !decoded_any_frame && saw_packet_error {
        return Err(MediaError::DecodeFailed {
            message: "audio stream produced no decodable frames".to_string(),
        });
    }

    // If a seek landed at EOF with zero decoded frames, retry sequentially from start in case the
    // container mis-handled backward seeking.
    if seeked && !decoded_any_frame {
        return Ok(WindowDecodePass::SeekOvershotOrUnanchored);
    }

    Ok(WindowDecodePass::Completed(out_samples))
}

/// Deterministically mixes multiple 48 kHz stereo PCM clips onto a `[0, duration)` timeline with
/// exact `zonda-time` integer sample placement, rational playback rate, gain scaling, and safe
/// soft-knee clipping protection (zero NaN/Inf, strictly bounded to `[-1.0, 1.0]`).
pub fn mix_pcm_clips(
    duration: Ticks,
    clips: &[PcmMixClip<'_>],
) -> Result<StereoPcmBuffer, MediaError> {
    if duration <= Ticks::ZERO {
        return Err(MediaError::EncodeFailed {
            message: "audio mix duration must be strictly positive".to_string(),
        });
    }
    let total_frames_u64 = ticks_to_sample_ceil(duration, TARGET_AUDIO_SAMPLE_RATE)?;
    if total_frames_u64 > MAX_AUDIO_MIX_SAMPLES {
        return Err(MediaError::EncodeFailed {
            message: format!(
                "audio mix sample count {total_frames_u64} exceeds maximum supported limit ({MAX_AUDIO_MIX_SAMPLES})"
            ),
        });
    }
    let total_frames = usize::try_from(total_frames_u64).map_err(|_| MediaError::EncodeFailed {
        message: "audio mix sample count overflows usize".to_string(),
    })?;
    let total_samples = total_frames
        .checked_mul(usize::from(TARGET_AUDIO_CHANNELS))
        .ok_or_else(|| MediaError::EncodeFailed {
            message: "audio mix buffer length overflow".to_string(),
        })?;

    // Validate every clip before allocating the accumulation buffer.
    for clip in clips {
        if clip.pcm.sample_rate != TARGET_AUDIO_SAMPLE_RATE {
            return Err(MediaError::EncodeFailed {
                message: format!(
                    "expected {} Hz PCM clip for mixing, got {} Hz",
                    TARGET_AUDIO_SAMPLE_RATE, clip.pcm.sample_rate
                ),
            });
        }
        if !clip
            .pcm
            .samples
            .len()
            .is_multiple_of(usize::from(TARGET_AUDIO_CHANNELS))
        {
            return Err(MediaError::EncodeFailed {
                message: "stereo PCM clip buffer length must be even".to_string(),
            });
        }
        if clip.timeline_in < Ticks::ZERO {
            return Err(MediaError::EncodeFailed {
                message: "clip timeline_in cannot be negative".to_string(),
            });
        }
        if clip.duration <= Ticks::ZERO {
            return Err(MediaError::EncodeFailed {
                message: "clip duration must be strictly positive".to_string(),
            });
        }
        if clip.source_in < Ticks::ZERO {
            return Err(MediaError::EncodeFailed {
                message: "clip source_in cannot be negative".to_string(),
            });
        }
        if !clip.playback_rate.is_positive() {
            return Err(MediaError::EncodeFailed {
                message: "clip playback_rate must be strictly positive".to_string(),
            });
        }
        if !clip.gain.is_finite() || clip.gain < 0.0 {
            return Err(MediaError::EncodeFailed {
                message: format!("clip gain {} must be finite and non-negative", clip.gain),
            });
        }
    }

    let mut acc = vec![0.0_f64; total_samples];

    for clip in clips {
        accumulate_clip_window(
            &mut acc,
            total_frames_u64,
            clip.pcm,
            0,
            clip.timeline_in,
            clip.duration,
            clip.source_in,
            clip.playback_rate,
            clip.gain,
        )?;
    }

    let mut samples = Vec::with_capacity(total_samples);
    for sample in acc {
        samples.push(soft_clip_sample(sample));
    }

    Ok(StereoPcmBuffer {
        sample_rate: TARGET_AUDIO_SAMPLE_RATE,
        samples,
    })
}

/// Computes the exact `[window_start, window_end)` 48 kHz source sample frame range required to
/// mix a clip span onto a timeline of `total_frames_u64` stereo frames (including interpolation
/// margin for non-unit `playback_rate`).
fn compute_span_source_window(
    total_frames_u64: u64,
    timeline_in: Ticks,
    duration: Ticks,
    source_in: Ticks,
    playback_rate: Rational,
) -> Result<Option<(u64, u64)>, MediaError> {
    let dst_start_u64 = ticks_to_sample_floor(timeline_in, TARGET_AUDIO_SAMPLE_RATE)?;
    let clip_end_ticks = timeline_in.checked_add(duration)?;
    let dst_end_u64 =
        ticks_to_sample_floor(clip_end_ticks, TARGET_AUDIO_SAMPLE_RATE)?.min(total_frames_u64);
    if dst_end_u64 <= dst_start_u64 {
        return Ok(None);
    }

    let span_frames = dst_end_u64.saturating_sub(dst_start_u64);
    let src_start_u64 = ticks_to_sample_floor(source_in, TARGET_AUDIO_SAMPLE_RATE)?;
    let window_end_u64 = if playback_rate == Rational::ONE {
        src_start_u64
            .checked_add(span_frames)
            .ok_or(TimeError::Overflow)?
    } else {
        let rate_num = i128::from(playback_rate.num());
        let rate_den = i128::from(playback_rate.den());
        let last_k = span_frames.saturating_sub(1);
        let max_pos_num = i128::from(src_start_u64)
            .checked_mul(rate_den)
            .and_then(|v| {
                i128::from(last_k)
                    .checked_mul(rate_num)
                    .and_then(|off| v.checked_add(off))
            })
            .ok_or(TimeError::Overflow)?;
        let max_idx0 = max_pos_num / rate_den;
        let max_idx_u64 = u64::try_from(max_idx0).map_err(|_| TimeError::Overflow)?;
        // +2 frames ensures `idx0 + 1` is present for linear interpolation at the final output sample.
        max_idx_u64.checked_add(2).ok_or(TimeError::Overflow)?
    };
    Ok(Some((src_start_u64, window_end_u64)))
}

#[allow(clippy::too_many_arguments)]
fn accumulate_clip_window(
    acc: &mut [f64],
    total_frames_u64: u64,
    pcm: &StereoPcmBuffer,
    window_start_u64: u64,
    timeline_in: Ticks,
    duration: Ticks,
    source_in: Ticks,
    playback_rate: Rational,
    gain_f32: f32,
) -> Result<(), MediaError> {
    if gain_f32 == 0.0 || pcm.frame_count() == 0 {
        return Ok(());
    }
    let dst_start_u64 = ticks_to_sample_floor(timeline_in, TARGET_AUDIO_SAMPLE_RATE)?;
    let clip_end_ticks = timeline_in.checked_add(duration)?;
    let dst_end_u64 =
        ticks_to_sample_floor(clip_end_ticks, TARGET_AUDIO_SAMPLE_RATE)?.min(total_frames_u64);
    if dst_end_u64 <= dst_start_u64 {
        return Ok(());
    }

    let src_start_u64 = ticks_to_sample_floor(source_in, TARGET_AUDIO_SAMPLE_RATE)?;
    let src_frames = pcm.frame_count();
    let gain = f64::from(gain_f32);

    let span_frames = usize::try_from(dst_end_u64.saturating_sub(dst_start_u64))
        .map_err(|_| MediaError::Time(TimeError::Overflow))?;
    let dst_start =
        usize::try_from(dst_start_u64).map_err(|_| MediaError::Time(TimeError::Overflow))?;

    if playback_rate == Rational::ONE {
        let local_start_u64 = src_start_u64.saturating_sub(window_start_u64);
        let local_start =
            usize::try_from(local_start_u64).map_err(|_| MediaError::Time(TimeError::Overflow))?;
        for k in 0..span_frames {
            let local_frame = local_start.saturating_add(k);
            if local_frame >= src_frames {
                break;
            }
            let src_idx = local_frame.saturating_mul(2);
            let dst_idx = dst_start.saturating_add(k).saturating_mul(2);
            let (l, r) = read_sanitized_stereo_frame(&pcm.samples, src_idx);
            if let Some(dst_pair) = acc.get_mut(dst_idx..dst_idx.saturating_add(2))
                && let [dst_l, dst_r] = dst_pair
            {
                *dst_l += l * gain;
                *dst_r += r * gain;
            }
        }
    } else {
        let rate_num = i128::from(playback_rate.num());
        let rate_den = i128::from(playback_rate.den());
        let src_start_num = i128::from(src_start_u64)
            .checked_mul(rate_den)
            .ok_or(TimeError::Overflow)?;
        let win_start_i128 = i128::from(window_start_u64);
        for k in 0..span_frames {
            let offset_num = i128::from(k as u64)
                .checked_mul(rate_num)
                .ok_or(TimeError::Overflow)?;
            let pos_num = src_start_num
                .checked_add(offset_num)
                .ok_or(TimeError::Overflow)?;
            let abs_idx0_i128 = pos_num / rate_den;
            let rem_i128 = pos_num % rate_den;
            if abs_idx0_i128 < win_start_i128 {
                continue;
            }
            let Ok(local_idx0) = usize::try_from(abs_idx0_i128 - win_start_i128) else {
                break;
            };
            if local_idx0 >= src_frames {
                break;
            }
            let (l0, r0) = read_sanitized_stereo_frame(&pcm.samples, local_idx0.saturating_mul(2));
            let (l, r) = if rem_i128 == 0 || local_idx0.saturating_add(1) >= src_frames {
                (l0, r0)
            } else {
                let frac = (rem_i128 as f64) / (rate_den as f64);
                let (l1, r1) = read_sanitized_stereo_frame(
                    &pcm.samples,
                    local_idx0.saturating_add(1).saturating_mul(2),
                );
                (l0 + (l1 - l0) * frac, r0 + (r1 - r0) * frac)
            };
            let dst_idx = dst_start.saturating_add(k).saturating_mul(2);
            if let Some(dst_pair) = acc.get_mut(dst_idx..dst_idx.saturating_add(2))
                && let [dst_l, dst_r] = dst_pair
            {
                *dst_l += l * gain;
                *dst_r += r * gain;
            }
        }
    }
    Ok(())
}

/// Decodes, resamples, and mixes every active audio span in an [`EvaluatedAudioPlan`] (including
/// explicit `AudioTrack` clips and optional video-attached audio) into 48 kHz stereo PCM.
///
/// Each span decodes only its required `[source_in, source_in + duration * playback_rate)` window
/// (seeking into the source media) and is mixed and dropped immediately so peak memory stays
/// bounded to one span window plus the output accumulator and excerpts from long sources succeed.
///
/// Returns `Ok(None)` when the composition defines no explicit `AudioTrack`s AND none of its
/// visible video clips contain an audio stream (preserving video-only MP4 export).
pub fn mix_audio_plan(
    project_dir: &Path,
    project: &Project,
    plan: &EvaluatedAudioPlan,
) -> Result<Option<StereoPcmBuffer>, MediaError> {
    validate_no_traversal(project_dir)?;
    project.validate()?;

    if plan.duration <= Ticks::ZERO {
        return Err(MediaError::EncodeFailed {
            message: "audio mix duration must be strictly positive".to_string(),
        });
    }
    let total_frames_u64 = ticks_to_sample_ceil(plan.duration, TARGET_AUDIO_SAMPLE_RATE)?;
    if total_frames_u64 > MAX_AUDIO_MIX_SAMPLES {
        if !plan.has_explicit_audio_tracks {
            // Preserve video-only MP4 export for >10 min timelines that define no explicit AudioTracks.
            return Ok(None);
        }
        return Err(MediaError::EncodeFailed {
            message: format!(
                "audio mix sample count {total_frames_u64} exceeds maximum supported limit ({MAX_AUDIO_MIX_SAMPLES})"
            ),
        });
    }
    let total_frames = usize::try_from(total_frames_u64).map_err(|_| MediaError::EncodeFailed {
        message: "audio mix sample count overflows usize".to_string(),
    })?;
    let total_samples = total_frames
        .checked_mul(usize::from(TARGET_AUDIO_CHANNELS))
        .ok_or_else(|| MediaError::EncodeFailed {
            message: "audio mix buffer length overflow".to_string(),
        })?;

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum SourceAudioProbeStatus {
        HasAudio,
        NoAudioStream,
        OptionalDecodeFailed,
    }

    // Track per-source availability without retaining decoded PCM buffers across spans.
    let mut source_status: HashMap<PathBuf, SourceAudioProbeStatus> = HashMap::new();
    let mut acc: Option<Vec<f64>> = if plan.has_explicit_audio_tracks {
        Some(vec![0.0_f64; total_samples])
    } else {
        None
    };

    for span in &plan.spans {
        if !span.effective_gain.is_finite() || span.effective_gain < 0.0 {
            return Err(MediaError::EncodeFailed {
                message: format!(
                    "clip gain {} must be finite and non-negative",
                    span.effective_gain
                ),
            });
        }
        let media =
            project
                .media
                .get(&span.media_id)
                .ok_or_else(|| MediaError::Doc(DocError::MissingReference {
                    kind: "smart_media",
                    id: span.media_id.clone(),
                }))?;
        let canonical_source = resolve_smart_media_path(project_dir, media)?;

        match source_status.get(&canonical_source).copied() {
            Some(SourceAudioProbeStatus::NoAudioStream) => {
                if !span.optional_video_audio {
                    return Err(MediaError::NoAudioStream {
                        path: canonical_source,
                    });
                }
                continue;
            }
            Some(SourceAudioProbeStatus::OptionalDecodeFailed) if span.optional_video_audio => {
                continue;
            }
            Some(SourceAudioProbeStatus::HasAudio | SourceAudioProbeStatus::OptionalDecodeFailed)
            | None => {}
        }

        let Some((window_start, window_end)) = compute_span_source_window(
            total_frames_u64,
            span.timeline_in,
            span.duration,
            span.source_in,
            span.playback_rate,
        )?
        else {
            if !span.optional_video_audio
                && !matches!(
                    source_status.get(&canonical_source),
                    Some(SourceAudioProbeStatus::HasAudio)
                )
            {
                let _ = probe_audio(&canonical_source)?;
                source_status.insert(canonical_source, SourceAudioProbeStatus::HasAudio);
            }
            continue;
        };

        if span.effective_gain == 0.0 {
            if !span.optional_video_audio
                && !matches!(
                    source_status.get(&canonical_source),
                    Some(SourceAudioProbeStatus::HasAudio)
                )
            {
                let _ = probe_audio(&canonical_source)?;
                source_status.insert(canonical_source, SourceAudioProbeStatus::HasAudio);
            }
            continue;
        }

        match decode_audio_window_48k_stereo(&canonical_source, window_start, Some(window_end)) {
            Ok(window_pcm) => {
                source_status.insert(canonical_source, SourceAudioProbeStatus::HasAudio);
                let mix_buf = acc.get_or_insert_with(|| vec![0.0_f64; total_samples]);
                accumulate_clip_window(
                    mix_buf,
                    total_frames_u64,
                    &window_pcm,
                    window_start,
                    span.timeline_in,
                    span.duration,
                    span.source_in,
                    span.playback_rate,
                    span.effective_gain,
                )?;
                // `window_pcm` drops immediately here before the next span is decoded.
            }
            Err(MediaError::NoAudioStream { .. }) if span.optional_video_audio => {
                source_status.insert(canonical_source, SourceAudioProbeStatus::NoAudioStream);
            }
            Err(
                MediaError::OpenFailed { .. }
                | MediaError::DecodeFailed { .. }
                | MediaError::UnsupportedFormat { .. },
            ) if span.optional_video_audio => {
                // Keep video-attached audio strictly best-effort so unsupported audio codecs,
                // corrupt audio packets, or oversized windows never regress video-only MP4 export.
                source_status.insert(
                    canonical_source,
                    SourceAudioProbeStatus::OptionalDecodeFailed,
                );
            }
            Err(err) => return Err(err),
        }
    }

    let Some(acc) = acc else {
        return Ok(None);
    };

    let mut samples = Vec::with_capacity(total_samples);
    for sample in acc {
        samples.push(soft_clip_sample(sample));
    }

    Ok(Some(StereoPcmBuffer {
        sample_rate: TARGET_AUDIO_SAMPLE_RATE,
        samples,
    }))
}

enum DrainStatus {
    Progress(bool),
    NeedFallbackSeek,
}

#[allow(clippy::too_many_arguments)]
fn drain_decoded_audio_frames(
    decoder: &mut ffmpeg::decoder::Audio,
    decoded: &mut FfAudioFrame,
    resampler_slot: &mut Option<ResamplingContext>,
    fallback_channels: u16,
    fallback_rate: u32,
    time_base: ffmpeg::Rational,
    stream_start_ticks: Ticks,
    window_start: u64,
    window_end: Option<u64>,
    seeked: bool,
    cursor_48k: &mut Option<i64>,
    max_interleaved_samples: usize,
    out_samples: &mut Vec<f32>,
) -> Result<DrainStatus, MediaError> {
    let mut decoded_any = false;
    while decoder.receive_frame(decoded).is_ok() {
        let in_samples = decoded.samples();
        if in_samples == 0 {
            continue;
        }
        decoded_any = true;

        if cursor_48k.is_none() {
            match decoded.timestamp().or_else(|| decoded.pts()) {
                Some(raw_pts) => {
                    let tb_num = i64::from(time_base.numerator());
                    let tb_den = i64::from(time_base.denominator());
                    if tb_num <= 0 || tb_den <= 0 {
                        if seeked {
                            return Ok(DrainStatus::NeedFallbackSeek);
                        }
                        *cursor_48k = Some(0);
                    } else {
                        let abs_ticks = Ticks::from_time_base(raw_pts, tb_num, tb_den)?;
                        let rel_ticks = abs_ticks.checked_sub(stream_start_ticks)?;
                        let frame_pos =
                            ticks_to_sample_signed_floor(rel_ticks, TARGET_AUDIO_SAMPLE_RATE)?;
                        let win_start_i64 =
                            i64::try_from(window_start).map_err(|_| TimeError::Overflow)?;
                        if seeked && frame_pos > win_start_i64 {
                            return Ok(DrainStatus::NeedFallbackSeek);
                        }
                        *cursor_48k = Some(frame_pos);
                    }
                }
                None => {
                    if seeked {
                        return Ok(DrainStatus::NeedFallbackSeek);
                    }
                    *cursor_48k = Some(0);
                }
            }
        }

        let frame_channels = match decoded.channels() {
            0 => fallback_channels,
            ch => ch,
        };
        let frame_layout = normalize_channel_layout(decoded.channel_layout(), frame_channels);
        decoded.set_channel_layout(frame_layout);

        let frame_rate = match decoded.rate() {
            0 => fallback_rate,
            r => r,
        };
        decoded.set_rate(frame_rate);

        let frame_format = decoded.format();

        let needs_new_resampler = match resampler_slot.as_ref() {
            Some(existing) => {
                let def = existing.input();
                def.format != frame_format
                    || def.channel_layout != frame_layout
                    || def.rate != frame_rate
            }
            None => true,
        };
        if needs_new_resampler {
            if let Some(prev) = resampler_slot.as_mut() {
                let mut cursor = cursor_48k.unwrap_or(0);
                flush_resampler_tail(
                    prev,
                    window_start,
                    window_end,
                    &mut cursor,
                    max_interleaved_samples,
                    out_samples,
                )?;
                *cursor_48k = Some(cursor);
            }
            let fresh = ResamplingContext::get(
                frame_format,
                frame_layout,
                frame_rate,
                Sample::F32(SampleType::Packed),
                ChannelLayout::STEREO,
                TARGET_AUDIO_SAMPLE_RATE,
            )
            .map_err(|err| MediaError::DecodeFailed {
                message: format!("failed to initialize audio resampler: {err}"),
            })?;
            *resampler_slot = Some(fresh);
        }

        let Some(resampler) = resampler_slot.as_mut() else {
            return Err(MediaError::DecodeFailed {
                message: "audio resampler unavailable".to_string(),
            });
        };

        let delay_in = resampler
            .delay()
            .map(|d| u64::try_from(d.input).unwrap_or(0))
            .unwrap_or(0);
        let total_in = u64::try_from(in_samples)
            .unwrap_or(0)
            .saturating_add(delay_in);
        let est_out_u64 = total_in
            .saturating_mul(u64::from(TARGET_AUDIO_SAMPLE_RATE))
            .saturating_add(u64::from(frame_rate.max(1)))
            / u64::from(frame_rate.max(1));
        let alloc_frames = usize::try_from(est_out_u64.saturating_add(64)).unwrap_or(4_096);

        let mut resampled = FfAudioFrame::new(
            Sample::F32(SampleType::Packed),
            alloc_frames.max(64),
            ChannelLayout::STEREO,
        );
        resampled.set_rate(TARGET_AUDIO_SAMPLE_RATE);

        resampler
            .run(decoded, &mut resampled)
            .map_err(|err| MediaError::DecodeFailed {
                message: format!("audio resampling failed: {err}"),
            })?;

        let mut cursor = cursor_48k.unwrap_or(0);
        append_windowed_packed_stereo_f32(
            &resampled,
            window_start,
            window_end,
            &mut cursor,
            max_interleaved_samples,
            out_samples,
        )?;
        *cursor_48k = Some(cursor);
    }
    Ok(DrainStatus::Progress(decoded_any))
}

fn flush_resampler_tail(
    resampler: &mut ResamplingContext,
    window_start: u64,
    window_end: Option<u64>,
    cursor_48k: &mut i64,
    max_interleaved_samples: usize,
    out_samples: &mut Vec<f32>,
) -> Result<(), MediaError> {
    for _ in 0..MAX_RESAMPLER_FLUSH_ITERATIONS {
        let mut flushed = FfAudioFrame::new(
            Sample::F32(SampleType::Packed),
            4_096,
            ChannelLayout::STEREO,
        );
        flushed.set_rate(TARGET_AUDIO_SAMPLE_RATE);
        match resampler.flush(&mut flushed) {
            Ok(delay) => {
                let produced = flushed.samples();
                if produced > 0 {
                    append_windowed_packed_stereo_f32(
                        &flushed,
                        window_start,
                        window_end,
                        cursor_48k,
                        max_interleaved_samples,
                        out_samples,
                    )?;
                }
                if delay.is_none() || produced == 0 {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    Ok(())
}

fn append_windowed_packed_stereo_f32(
    frame: &FfAudioFrame,
    window_start: u64,
    window_end: Option<u64>,
    cursor_48k: &mut i64,
    max_interleaved_samples: usize,
    out_samples: &mut Vec<f32>,
) -> Result<(), MediaError> {
    let sample_frames = frame.samples();
    if sample_frames == 0 {
        return Ok(());
    }
    if frame.planes() == 0
        || frame.format() != Sample::F32(SampleType::Packed)
        || frame.channels() != TARGET_AUDIO_CHANNELS
    {
        return Err(MediaError::DecodeFailed {
            message: "resampled audio frame has unexpected format or unallocated buffer".to_string(),
        });
    }

    let block_start = *cursor_48k;
    let produced_i64 = i64::try_from(sample_frames).map_err(|_| TimeError::Overflow)?;
    let block_end = block_start
        .checked_add(produced_i64)
        .ok_or(TimeError::Overflow)?;
    *cursor_48k = block_end;

    let win_start_i64 = i64::try_from(window_start).map_err(|_| TimeError::Overflow)?;
    let ov_start = block_start.max(win_start_i64);
    let ov_end = match window_end {
        Some(end) => block_end.min(i64::try_from(end).map_err(|_| TimeError::Overflow)?),
        None => block_end,
    };
    if ov_end <= ov_start {
        return Ok(());
    }

    let src_frame_offset = usize::try_from(ov_start - block_start).map_err(|_| TimeError::Overflow)?;
    let copy_frames = usize::try_from(ov_end - ov_start).map_err(|_| TimeError::Overflow)?;
    let dst_frame_offset =
        usize::try_from(ov_start - win_start_i64).map_err(|_| TimeError::Overflow)?;

    let channels = usize::from(TARGET_AUDIO_CHANNELS);
    let src_start = src_frame_offset.saturating_mul(channels);
    let copy_samples = copy_frames.saturating_mul(channels);
    let src_end = src_start.saturating_add(copy_samples);
    let needed_out_samples = dst_frame_offset
        .saturating_mul(channels)
        .saturating_add(copy_samples);

    if needed_out_samples > max_interleaved_samples {
        return Err(MediaError::DecodeFailed {
            message: format!(
                "decoded audio exceeds maximum supported buffer limit ({MAX_AUDIO_MIX_SAMPLES} frames)"
            ),
        });
    }

    let plane = frame.plane::<f32>(0);
    let slice = plane.get(src_start..src_end).ok_or_else(|| MediaError::DecodeFailed {
        message: "resampled audio frame plane shorter than expected sample count".to_string(),
    })?;

    let dst_start = dst_frame_offset.saturating_mul(channels);
    if out_samples.len() < dst_start {
        out_samples.resize(dst_start, 0.0);
    }
    if out_samples.len() == dst_start {
        out_samples.reserve(copy_samples);
        for &sample in slice {
            let sanitized = if sample.is_finite() {
                sample.clamp(-1.0, 1.0)
            } else {
                0.0
            };
            out_samples.push(sanitized);
        }
    } else {
        if out_samples.len() < needed_out_samples {
            out_samples.resize(needed_out_samples, 0.0);
        }
        if let Some(dst_slice) = out_samples.get_mut(dst_start..needed_out_samples) {
            for (dst, &sample) in dst_slice.iter_mut().zip(slice.iter()) {
                *dst = if sample.is_finite() {
                    sample.clamp(-1.0, 1.0)
                } else {
                    0.0
                };
            }
        }
    }
    Ok(())
}

fn ticks_to_sample_signed_floor(ticks: Ticks, sample_rate: u32) -> Result<i64, MediaError> {
    if sample_rate == 0 {
        return Err(MediaError::Time(TimeError::ZeroDenominator));
    }
    let numerator = i128::from(ticks.as_i64())
        .checked_mul(i128::from(sample_rate))
        .ok_or(TimeError::Overflow)?;
    let denominator = i128::from(TICKS_PER_SECOND);
    let q = numerator / denominator;
    let r = numerator % denominator;
    let floored = if r < 0 {
        q.checked_sub(1).ok_or(TimeError::Overflow)?
    } else {
        q
    };
    i64::try_from(floored).map_err(|_| MediaError::Time(TimeError::Overflow))
}

fn extract_audio_stream_start_ticks(
    ictx: &ffmpeg::format::context::Input,
    stream: &ffmpeg::Stream<'_>,
) -> Result<Ticks, MediaError> {
    let stream_start = stream.start_time();
    if stream_start > 0 && stream_start != ffmpeg::ffi::AV_NOPTS_VALUE {
        let tb = stream.time_base();
        if tb.numerator() > 0 && tb.denominator() > 0 {
            return Ok(Ticks::from_time_base(
                stream_start,
                i64::from(tb.numerator()),
                i64::from(tb.denominator()),
            )?);
        }
    }
    // SAFETY: `ictx` owns a valid, non-null `AVFormatContext` for the duration of this borrow.
    let container_start = unsafe { (*ictx.as_ptr()).start_time };
    if container_start > 0 && container_start != ffmpeg::ffi::AV_NOPTS_VALUE {
        return Ok(Ticks::from_time_base(
            container_start,
            1,
            i64::from(ffmpeg::ffi::AV_TIME_BASE),
        )?);
    }
    Ok(Ticks::ZERO)
}

fn normalize_channel_layout(layout: ChannelLayout, channels: u16) -> ChannelLayout {
    if !layout.is_empty() && layout.channels() > 0 {
        layout
    } else {
        ChannelLayout::default(i32::from(channels))
    }
}

fn extract_audio_duration_ticks(
    ictx: &ffmpeg::format::context::Input,
    stream: &ffmpeg::Stream<'_>,
) -> Result<Ticks, MediaError> {
    let stream_dur = stream.duration();
    if stream_dur > 0 && stream_dur != ffmpeg::ffi::AV_NOPTS_VALUE {
        let tb = stream.time_base();
        if tb.numerator() > 0 && tb.denominator() > 0 {
            return Ok(Ticks::from_time_base(
                stream_dur,
                i64::from(tb.numerator()),
                i64::from(tb.denominator()),
            )?);
        }
    }

    let container_dur = ictx.duration();
    if container_dur > 0 && container_dur != ffmpeg::ffi::AV_NOPTS_VALUE {
        return Ok(Ticks::from_time_base(
            container_dur,
            1,
            i64::from(ffmpeg::ffi::AV_TIME_BASE),
        )?);
    }

    Ok(Ticks::ZERO)
}

fn scan_audio_packet_duration(
    ictx: &mut ffmpeg::format::context::Input,
    audio_stream_idx: usize,
    tb: ffmpeg::Rational,
) -> Result<Ticks, MediaError> {
    let tb_num = i64::from(tb.numerator());
    let tb_den = i64::from(tb.denominator());
    if tb_num <= 0 || tb_den <= 0 {
        return Ok(Ticks::ZERO);
    }

    let mut total_dur: i64 = 0;
    let mut min_pts: Option<i64> = None;
    let mut max_end: Option<i64> = None;
    let mut scanned: u64 = 0;

    for (stream, packet) in ictx.packets() {
        scanned = scanned.saturating_add(1);
        if scanned > MAX_PROBE_AUDIO_PACKETS {
            break;
        }
        if stream.index() != audio_stream_idx {
            continue;
        }
        let dur = packet.duration().max(0);
        total_dur = total_dur.saturating_add(dur);
        if let Some(pts) = packet.pts() {
            min_pts = Some(min_pts.map_or(pts, |m| m.min(pts)));
            let end = pts.saturating_add(dur);
            max_end = Some(max_end.map_or(end, |m| m.max(end)));
        }
    }

    let span = match (min_pts, max_end) {
        (Some(start), Some(end)) if end > start => end.saturating_sub(start),
        _ => total_dur,
    };
    if span > 0 {
        Ok(Ticks::from_time_base(span, tb_num, tb_den)?)
    } else {
        Ok(Ticks::ZERO)
    }
}

#[inline]
fn read_sanitized_stereo_frame(samples: &[f32], idx: usize) -> (f64, f64) {
    let l = samples
        .get(idx)
        .copied()
        .filter(|s| s.is_finite())
        .map(f64::from)
        .unwrap_or(0.0);
    let r = samples
        .get(idx.saturating_add(1))
        .copied()
        .filter(|s| s.is_finite())
        .map(f64::from)
        .unwrap_or(0.0);
    (l, r)
}

/// Linearly passes samples within `[-0.95, 0.95]` and smoothly soft-clips peaks into `[-1.0, 1.0]`,
/// neutralizing any non-finite value to `0.0`.
#[inline]
pub(crate) fn soft_clip_sample(sample: f64) -> f32 {
    if !sample.is_finite() {
        return 0.0;
    }
    const KNEE: f64 = 0.95;
    const HEADROOM: f64 = 1.0 - KNEE;
    let abs = sample.abs();
    let limited = if abs <= KNEE {
        sample
    } else {
        let excess = (abs - KNEE) / HEADROOM;
        sample.signum() * (KNEE + HEADROOM * excess.tanh())
    };
    (limited as f32).clamp(-1.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_48khz_tick_sample_conversions_have_zero_drift() {
        for ms in [0_i64, 1, 10, 33, 250, 500, 1_000, 60_000] {
            let ticks = Ticks::from_millis(ms).expect("ms ticks");
            let samples = ticks_to_sample_floor(ticks, TARGET_AUDIO_SAMPLE_RATE).expect("samples");
            assert_eq!(samples, (ms as u64) * 48);
            assert_eq!(
                sample_to_ticks(samples, TARGET_AUDIO_SAMPLE_RATE).expect("roundtrip"),
                ticks
            );
        }
    }

    #[test]
    fn soft_clip_is_linear_below_knee_and_strictly_bounded_for_hot_or_nan_inputs() {
        assert!((soft_clip_sample(0.5) - 0.5).abs() < 1e-6);
        assert!((soft_clip_sample(-0.9) + 0.9).abs() < 1e-6);
        assert_eq!(soft_clip_sample(f64::NAN), 0.0);
        assert_eq!(soft_clip_sample(f64::INFINITY), 0.0);
        assert_eq!(soft_clip_sample(f64::NEG_INFINITY), 0.0);
        let hot = soft_clip_sample(12.0);
        assert!(hot.is_finite() && hot > 0.95 && hot <= 1.0);
        let neg_hot = soft_clip_sample(-12.0);
        assert!(neg_hot.is_finite() && (-1.0..-0.95).contains(&neg_hot));
    }
}
