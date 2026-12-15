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
    WHISPER_AUDIO_SAMPLE_RATE, extract_audio_to_wav, extract_audio_to_wav_with_limit,
};
use crate::decode::ensure_ffmpeg_initialized;
use crate::error::MediaError;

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

    let (audio_stream_idx, mut decoder, src_rate, src_channels) = {
        let stream = ictx
            .streams()
            .best(ffmpeg::media::Type::Audio)
            .ok_or_else(|| MediaError::NoAudioStream {
                path: path.to_path_buf(),
            })?;
        let idx = stream.index();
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
        (idx, dec, rate, channels)
    };

    let mut resampler: Option<ResamplingContext> = None;

    let max_interleaved_samples = usize::try_from(MAX_AUDIO_MIX_SAMPLES)
        .unwrap_or(usize::MAX / 2)
        .saturating_mul(usize::from(TARGET_AUDIO_CHANNELS));
    let mut out_samples: Vec<f32> = Vec::new();
    let mut decoded = FfAudioFrame::empty();
    let mut decoded_any_frame = false;
    let mut saw_packet_error = false;

    for (stream, packet) in ictx.packets() {
        if stream.index() != audio_stream_idx {
            continue;
        }
        if decoder.send_packet(&packet).is_err() {
            saw_packet_error = true;
            continue;
        }
        if drain_decoded_audio_frames(
            &mut decoder,
            &mut decoded,
            &mut resampler,
            src_channels,
            src_rate,
            max_interleaved_samples,
            &mut out_samples,
        )? {
            decoded_any_frame = true;
        }
    }

    let _ = decoder.send_eof();
    if drain_decoded_audio_frames(
        &mut decoder,
        &mut decoded,
        &mut resampler,
        src_channels,
        src_rate,
        max_interleaved_samples,
        &mut out_samples,
    )? {
        decoded_any_frame = true;
    }

    // Flush any remaining FIR resampler tail samples once at EOF.
    if let Some(resampler) = resampler.as_mut() {
        flush_resampler_tail(resampler, max_interleaved_samples, &mut out_samples)?;
    }

    if !decoded_any_frame && saw_packet_error {
        return Err(MediaError::DecodeFailed {
            message: "audio stream produced no decodable frames".to_string(),
        });
    }

    Ok(StereoPcmBuffer {
        sample_rate: TARGET_AUDIO_SAMPLE_RATE,
        samples: out_samples,
    })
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
        if clip.gain == 0.0 || clip.pcm.frame_count() == 0 {
            continue;
        }
        let dst_start_u64 = ticks_to_sample_floor(clip.timeline_in, TARGET_AUDIO_SAMPLE_RATE)?;
        let clip_end_ticks = clip.timeline_in.checked_add(clip.duration)?;
        let dst_end_u64 =
            ticks_to_sample_floor(clip_end_ticks, TARGET_AUDIO_SAMPLE_RATE)?.min(total_frames_u64);
        if dst_end_u64 <= dst_start_u64 {
            continue;
        }

        let src_start_u64 = ticks_to_sample_floor(clip.source_in, TARGET_AUDIO_SAMPLE_RATE)?;
        let src_frames = clip.pcm.frame_count();
        let gain = f64::from(clip.gain);

        let span_frames = usize::try_from(dst_end_u64.saturating_sub(dst_start_u64))
            .map_err(|_| MediaError::Time(TimeError::Overflow))?;
        let dst_start =
            usize::try_from(dst_start_u64).map_err(|_| MediaError::Time(TimeError::Overflow))?;

        if clip.playback_rate == Rational::ONE {
            let src_start =
                usize::try_from(src_start_u64).map_err(|_| MediaError::Time(TimeError::Overflow))?;
            for k in 0..span_frames {
                let src_frame = src_start.saturating_add(k);
                if src_frame >= src_frames {
                    break;
                }
                let src_idx = src_frame.saturating_mul(2);
                let dst_idx = dst_start.saturating_add(k).saturating_mul(2);
                let (l, r) = read_sanitized_stereo_frame(&clip.pcm.samples, src_idx);
                if let Some(dst_pair) = acc.get_mut(dst_idx..dst_idx.saturating_add(2))
                    && let [dst_l, dst_r] = dst_pair
                {
                    *dst_l += l * gain;
                    *dst_r += r * gain;
                }
            }
        } else {
            let rate_num = i128::from(clip.playback_rate.num());
            let rate_den = i128::from(clip.playback_rate.den());
            let src_start_num = i128::from(src_start_u64)
                .checked_mul(rate_den)
                .ok_or(TimeError::Overflow)?;
            for k in 0..span_frames {
                let offset_num = i128::from(k as u64)
                    .checked_mul(rate_num)
                    .ok_or(TimeError::Overflow)?;
                let pos_num = src_start_num
                    .checked_add(offset_num)
                    .ok_or(TimeError::Overflow)?;
                let idx0_i128 = pos_num / rate_den;
                let rem_i128 = pos_num % rate_den;
                let Ok(idx0) = usize::try_from(idx0_i128) else {
                    break;
                };
                if idx0 >= src_frames {
                    break;
                }
                let (l0, r0) = read_sanitized_stereo_frame(&clip.pcm.samples, idx0.saturating_mul(2));
                let (l, r) = if rem_i128 == 0 || idx0.saturating_add(1) >= src_frames {
                    (l0, r0)
                } else {
                    let frac = (rem_i128 as f64) / (rate_den as f64);
                    let (l1, r1) = read_sanitized_stereo_frame(
                        &clip.pcm.samples,
                        idx0.saturating_add(1).saturating_mul(2),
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

/// Decodes, resamples, and mixes every active audio span in an [`EvaluatedAudioPlan`] (including
/// explicit `AudioTrack` clips and optional video-attached audio) into 48 kHz stereo PCM.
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

    let mut decoded_cache: HashMap<PathBuf, Option<StereoPcmBuffer>> = HashMap::new();
    let mut resolved_spans: Vec<(PathBuf, usize)> = Vec::new();

    for (span_idx, span) in plan.spans.iter().enumerate() {
        let media =
            project
                .media
                .get(&span.media_id)
                .ok_or_else(|| MediaError::Doc(DocError::MissingReference {
                    kind: "smart_media",
                    id: span.media_id.clone(),
                }))?;
        let canonical_source = resolve_smart_media_path(project_dir, media)?;
        match decoded_cache.get(&canonical_source) {
            Some(Some(_)) => {
                resolved_spans.push((canonical_source, span_idx));
            }
            Some(None) => {
                if !span.optional_video_audio {
                    return Err(MediaError::NoAudioStream {
                        path: canonical_source,
                    });
                }
            }
            None => match decode_audio_pcm_48k_stereo(&canonical_source) {
                Ok(buf) => {
                    decoded_cache.insert(canonical_source.clone(), Some(buf));
                    resolved_spans.push((canonical_source, span_idx));
                }
                Err(MediaError::NoAudioStream { .. }) if span.optional_video_audio => {
                    decoded_cache.insert(canonical_source, None);
                }
                Err(err) => return Err(err),
            },
        }
    }

    if !plan.has_explicit_audio_tracks && resolved_spans.is_empty() {
        return Ok(None);
    }

    let mut mix_clips: Vec<PcmMixClip<'_>> = Vec::with_capacity(resolved_spans.len());
    for (path, span_idx) in &resolved_spans {
        let Some(span) = plan.spans.get(*span_idx) else {
            continue;
        };
        let Some(Some(pcm)) = decoded_cache.get(path) else {
            continue;
        };
        mix_clips.push(PcmMixClip {
            pcm,
            timeline_in: span.timeline_in,
            duration: span.duration,
            source_in: span.source_in,
            playback_rate: span.playback_rate,
            gain: span.effective_gain,
        });
    }

    let mixed = mix_pcm_clips(plan.duration, &mix_clips)?;
    Ok(Some(mixed))
}

fn drain_decoded_audio_frames(
    decoder: &mut ffmpeg::decoder::Audio,
    decoded: &mut FfAudioFrame,
    resampler_slot: &mut Option<ResamplingContext>,
    fallback_channels: u16,
    fallback_rate: u32,
    max_interleaved_samples: usize,
    out_samples: &mut Vec<f32>,
) -> Result<bool, MediaError> {
    let mut decoded_any = false;
    while decoder.receive_frame(decoded).is_ok() {
        let in_samples = decoded.samples();
        if in_samples == 0 {
            continue;
        }
        decoded_any = true;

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
                flush_resampler_tail(prev, max_interleaved_samples, out_samples)?;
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

        append_packed_stereo_f32(&resampled, max_interleaved_samples, out_samples)?;
    }
    Ok(decoded_any)
}

fn flush_resampler_tail(
    resampler: &mut ResamplingContext,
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
                    append_packed_stereo_f32(&flushed, max_interleaved_samples, out_samples)?;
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

fn append_packed_stereo_f32(
    frame: &FfAudioFrame,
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
    let count = sample_frames.saturating_mul(usize::from(TARGET_AUDIO_CHANNELS));
    if out_samples.len().saturating_add(count) > max_interleaved_samples {
        return Err(MediaError::DecodeFailed {
            message: format!(
                "decoded audio exceeds maximum supported buffer limit ({MAX_AUDIO_MIX_SAMPLES} frames)"
            ),
        });
    }
    let plane = frame.plane::<f32>(0);
    let slice = plane.get(..count).ok_or_else(|| MediaError::DecodeFailed {
        message: "resampled audio frame plane shorter than expected sample count".to_string(),
    })?;
    out_samples.reserve(count);
    for &sample in slice {
        let sanitized = if sample.is_finite() {
            sample.clamp(-1.0, 1.0)
        } else {
            0.0
        };
        out_samples.push(sanitized);
    }
    Ok(())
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
