use std::fs::{self, OpenOptions};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use ffmpeg_next as ffmpeg;
use ffmpeg_next::ChannelLayout;
use ffmpeg_next::format::Pixel;
use ffmpeg_next::format::sample::{Sample, Type as SampleType};
use ffmpeg_next::util::color::{Range as FfRange, Space as FfSpace};
use ffmpeg_next::util::frame::audio::Audio as FfAudioFrame;
use ffmpeg_next::util::frame::video::Video as FfVideoFrame;
use serde::{Deserialize, Serialize};
use zonda_doc::{
    DocError, EXPORTS_DIR_NAME, MAX_CANVAS_DIMENSION, resolve_export_path_in_dir,
    resolve_project_export_path, validate_no_traversal,
};
use zonda_time::FrameRate;

use crate::audio::{TARGET_AUDIO_CHANNELS, TARGET_AUDIO_SAMPLE_RATE, soft_clip_sample};
use crate::decode::ensure_ffmpeg_initialized;
use crate::error::MediaError;

static EXPORT_TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Maximum number of frames accepted for a single MP4 export job (~9.2 hours at 30fps),
/// preventing unbounded encode loops from untrusted `zonda.json` durations.
pub const MAX_MP4_EXPORT_FRAMES: u64 = 1_000_000;

/// Lifecycle state of a tracked Zonda `Export Job` (shared with `zondad` and `U5e`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportJobState {
    Queued,
    Running,
    Completed,
    Failed,
    Cancelled,
}

/// Structured progress snapshot for a tracked Zonda `Export Job`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportJobProgress {
    pub current_frame: u64,
    pub total_frames: u64,
    pub state: ExportJobState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl ExportJobProgress {
    pub fn queued(total_frames: u64) -> Self {
        Self {
            current_frame: 0,
            total_frames,
            state: ExportJobState::Queued,
            error: None,
        }
    }

    pub fn running(current_frame: u64, total_frames: u64) -> Self {
        Self {
            current_frame,
            total_frames,
            state: ExportJobState::Running,
            error: None,
        }
    }

    pub fn completed(total_frames: u64) -> Self {
        Self {
            current_frame: total_frames,
            total_frames,
            state: ExportJobState::Completed,
            error: None,
        }
    }

    pub fn failed(current_frame: u64, total_frames: u64, error: impl Into<String>) -> Self {
        Self {
            current_frame,
            total_frames,
            state: ExportJobState::Failed,
            error: Some(error.into()),
        }
    }

    pub fn cancelled(current_frame: u64, total_frames: u64) -> Self {
        Self {
            current_frame,
            total_frames,
            state: ExportJobState::Cancelled,
            error: None,
        }
    }

    pub fn is_terminal(&self) -> bool {
        matches!(
            self.state,
            ExportJobState::Completed | ExportJobState::Failed | ExportJobState::Cancelled
        )
    }
}

/// Optional progress listener notified on every frame and terminal `Export Job` state transition.
pub type ProgressCallback = Box<dyn FnMut(&ExportJobProgress) + Send>;

/// Optional AAC audio stream encoding configuration muxed alongside H.264 video.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioEncodeConfig {
    pub sample_rate: u32,
    pub channels: u16,
    pub bit_rate: u32,
}

impl AudioEncodeConfig {
    pub const DEFAULT_SAMPLE_RATE: u32 = TARGET_AUDIO_SAMPLE_RATE;
    pub const DEFAULT_CHANNELS: u16 = TARGET_AUDIO_CHANNELS;
    pub const DEFAULT_BIT_RATE: u32 = 192_000;

    /// Canonical 48 kHz stereo AAC configuration (192 kbps).
    pub fn stereo_48khz() -> Self {
        Self {
            sample_rate: Self::DEFAULT_SAMPLE_RATE,
            channels: Self::DEFAULT_CHANNELS,
            bit_rate: Self::DEFAULT_BIT_RATE,
        }
    }

    pub fn validate(&self) -> Result<(), MediaError> {
        let Self {
            sample_rate,
            channels,
            bit_rate,
        } = *self;
        if sample_rate != TARGET_AUDIO_SAMPLE_RATE {
            return Err(MediaError::EncodeFailed {
                message: format!(
                    "AAC audio sample_rate {sample_rate} must be {TARGET_AUDIO_SAMPLE_RATE} Hz"
                ),
            });
        }
        if channels != TARGET_AUDIO_CHANNELS {
            return Err(MediaError::EncodeFailed {
                message: format!(
                    "AAC audio channels {channels} must be {TARGET_AUDIO_CHANNELS} (stereo)"
                ),
            });
        }
        if !(32_000..=512_000).contains(&bit_rate) {
            return Err(MediaError::EncodeFailed {
                message: format!("AAC bit_rate {bit_rate} must be within 32_000..=512_000 bps"),
            });
        }
        Ok(())
    }
}

/// H.264 MP4 encoding configuration with optional AAC audio stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mp4EncodeConfig {
    pub width: u32,
    pub height: u32,
    pub frame_rate: FrameRate,
    pub total_frames: u64,
    /// Quality CRF value (`0..=51`; lower = higher quality; default `18`).
    pub crf: u8,
    /// Optional AAC stereo audio track configuration (`None` = video-only MP4).
    pub audio: Option<AudioEncodeConfig>,
}

impl Mp4EncodeConfig {
    /// Default high-fidelity H.264 CRF achieving well over `32 dB` PSNR against headless goldens.
    pub const DEFAULT_CRF: u8 = 18;

    pub fn new(width: u32, height: u32, frame_rate: FrameRate, total_frames: u64) -> Self {
        Self {
            width,
            height,
            frame_rate,
            total_frames,
            crf: Self::DEFAULT_CRF,
            audio: None,
        }
    }

    /// Enables an interleaved AAC audio stream alongside H.264 video.
    pub fn with_audio(mut self, audio: AudioEncodeConfig) -> Self {
        self.audio = Some(audio);
        self
    }

    pub fn validate(&self) -> Result<(), MediaError> {
        let Self {
            width,
            height,
            frame_rate,
            total_frames,
            crf,
            audio,
        } = *self;

        if width < 2
            || height < 2
            || width > MAX_CANVAS_DIMENSION
            || height > MAX_CANVAS_DIMENSION
            || width % 2 != 0
            || height % 2 != 0
        {
            return Err(MediaError::InvalidDimensions { width, height });
        }

        frame_rate.validate()?;
        if i32::try_from(frame_rate.num).is_err() || i32::try_from(frame_rate.den).is_err() {
            return Err(MediaError::EncodeFailed {
                message: format!(
                    "frame rate {}/{} exceeds FFmpeg rational range",
                    frame_rate.num, frame_rate.den
                ),
            });
        }

        if total_frames == 0 {
            return Err(MediaError::EncodeFailed {
                message: "total_frames must be greater than zero".to_string(),
            });
        }
        if total_frames > MAX_MP4_EXPORT_FRAMES {
            return Err(MediaError::EncodeFailed {
                message: format!(
                    "total_frames {total_frames} exceeds maximum supported limit ({MAX_MP4_EXPORT_FRAMES})"
                ),
            });
        }

        if crf > 51 {
            return Err(MediaError::EncodeFailed {
                message: format!("H.264 CRF {crf} must be within 0..=51"),
            });
        }

        if let Some(audio_cfg) = audio {
            audio_cfg.validate()?;
        }

        Ok(())
    }
}

/// Summary returned after an H.264 (+ optional AAC) MP4 stream is flushed, muxed, and atomically
/// committed to disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mp4EncodeReport {
    pub output_path: PathBuf,
    pub width: u32,
    pub height: u32,
    pub frame_rate: FrameRate,
    pub frames_encoded: u64,
    pub encoder_name: String,
    pub audio_encoder_name: Option<String>,
    pub audio_samples_encoded: u64,
    pub progress: ExportJobProgress,
}

/// Internal/public encoding boundary keeping `ffmpeg-next` strictly isolated inside `zonda-media`
/// behind an opaque trait (ADR-0004).
pub trait VideoFrameEncoder {
    /// Encodes one straight RGBA8 frame (`width * height * 4` bytes) at sequential `frame_index`.
    fn encode_rgba_frame(&mut self, rgba8: &[u8], frame_index: u64) -> Result<(), MediaError>;

    /// Encodes interleaved stereo `f32` PCM samples (`[L0, R0, L1, R1, ...]`, finite in `[-1.0, 1.0]`)
    /// into the muxed AAC audio stream when `Mp4EncodeConfig::audio` is enabled.
    fn encode_audio_pcm_f32(&mut self, interleaved_stereo: &[f32]) -> Result<(), MediaError>;

    /// Returns the latest structured [`ExportJobProgress`] snapshot.
    fn progress(&self) -> ExportJobProgress;

    /// Flushes delayed packets, writes the MP4 trailer, atomically moves the output into place,
    /// and returns the final [`Mp4EncodeReport`].
    fn finish(self: Box<Self>) -> Result<Mp4EncodeReport, MediaError>;
}

/// Validates `rel_out` strictly inside `<project_dir>/exports/` before creating any directory or
/// file, then opens an isolated `ffmpeg-next` H.264 MP4 encoder behind [`VideoFrameEncoder`].
pub fn open_project_h264_mp4_encoder(
    project_dir: &Path,
    rel_out: &str,
    config: Mp4EncodeConfig,
    on_progress: Option<ProgressCallback>,
) -> Result<Box<dyn VideoFrameEncoder>, MediaError> {
    config.validate()?;
    validate_no_traversal(project_dir)?;

    let canonical_project = fs::canonicalize(project_dir).map_err(|source| MediaError::Io {
        path: project_dir.to_path_buf(),
        source,
    })?;
    let final_path = resolve_project_export_path(&canonical_project, rel_out)?;
    reject_existing_directory(&final_path)?;
    let parent_dir = final_path
        .parent()
        .ok_or_else(|| {
            MediaError::Doc(DocError::PathTraversal {
                path: final_path.clone(),
            })
        })?
        .to_path_buf();
    ensure_project_export_parent_dirs(&canonical_project, &parent_dir)?;

    let encoder = FfmpegH264Mp4Encoder::open(
        final_path,
        parent_dir,
        ExportRootCheck::ProjectExports(canonical_project),
        config,
        on_progress,
    )?;
    Ok(Box::new(encoder))
}

/// Validates `rel_out` strictly inside an explicit validated `output_dir`, then opens an isolated
/// `ffmpeg-next` H.264 MP4 encoder behind [`VideoFrameEncoder`].
pub fn open_h264_mp4_encoder_in_dir(
    output_dir: &Path,
    rel_out: &str,
    config: Mp4EncodeConfig,
    on_progress: Option<ProgressCallback>,
) -> Result<Box<dyn VideoFrameEncoder>, MediaError> {
    config.validate()?;
    validate_no_traversal(output_dir)?;

    let final_path = resolve_export_path_in_dir(output_dir, rel_out)?;
    reject_existing_directory(&final_path)?;
    let parent_dir = final_path
        .parent()
        .ok_or_else(|| {
            MediaError::Doc(DocError::PathTraversal {
                path: final_path.clone(),
            })
        })?
        .to_path_buf();
    let canonical_base = ensure_explicit_export_parent_dirs(output_dir, &parent_dir)?;

    let encoder = FfmpegH264Mp4Encoder::open(
        final_path,
        parent_dir,
        ExportRootCheck::ExplicitDir(canonical_base),
        config,
        on_progress,
    )?;
    Ok(Box::new(encoder))
}

enum ExportRootCheck {
    ProjectExports(PathBuf),
    ExplicitDir(PathBuf),
}

struct ActiveAudioMux {
    encoder: ffmpeg::encoder::audio::Encoder,
    stream_index: usize,
    encoder_time_base: ffmpeg::Rational,
    stream_time_base: ffmpeg::Rational,
    frame_size: usize,
    sample_rate: u32,
    supports_small_last_frame: bool,
    pending_interleaved: Vec<f32>,
    next_pts: i64,
    samples_encoded: u64,
}

struct ActiveFfmpegMux {
    octx: ffmpeg::format::context::Output,
    encoder: ffmpeg::encoder::video::Encoder,
    stream_index: usize,
    encoder_time_base: ffmpeg::Rational,
    stream_time_base: ffmpeg::Rational,
    yuv_frame: FfVideoFrame,
    u_scratch: Vec<u8>,
    v_scratch: Vec<u8>,
    audio: Option<ActiveAudioMux>,
}

struct FfmpegH264Mp4Encoder {
    config: Mp4EncodeConfig,
    final_path: PathBuf,
    temp_path: PathBuf,
    parent_dir: PathBuf,
    root_check: ExportRootCheck,
    encoder_name: String,
    audio_encoder_name: Option<String>,
    mux: Option<ActiveFfmpegMux>,
    frames_encoded: u64,
    progress: ExportJobProgress,
    on_progress: Option<ProgressCallback>,
    finalized: bool,
}

impl FfmpegH264Mp4Encoder {
    fn open(
        final_path: PathBuf,
        parent_dir: PathBuf,
        root_check: ExportRootCheck,
        config: Mp4EncodeConfig,
        on_progress: Option<ProgressCallback>,
    ) -> Result<Self, MediaError> {
        ensure_ffmpeg_initialized()?;

        let codec = select_h264_encoder()?;
        let encoder_name = codec.name().to_string();
        let audio_codec = if config.audio.is_some() {
            Some(select_aac_encoder()?)
        } else {
            None
        };
        let audio_encoder_name = audio_codec.map(|c| c.name().to_string());

        let temp_path = reserve_staged_temp_mp4(&parent_dir)?;

        let result = Self::init_ffmpeg_mux(&temp_path, codec, &encoder_name, audio_codec, config);
        let mux = match result {
            Ok(mux) => mux,
            Err(err) => {
                let _ = fs::remove_file(&temp_path);
                return Err(err);
            }
        };

        Ok(Self {
            config,
            final_path,
            temp_path,
            parent_dir,
            root_check,
            encoder_name,
            audio_encoder_name,
            mux: Some(mux),
            frames_encoded: 0,
            progress: ExportJobProgress::queued(config.total_frames),
            on_progress,
            finalized: false,
        })
    }

    fn init_ffmpeg_mux(
        temp_path: &Path,
        codec: ffmpeg::Codec,
        encoder_name: &str,
        audio_codec: Option<ffmpeg::Codec>,
        config: Mp4EncodeConfig,
    ) -> Result<ActiveFfmpegMux, MediaError> {
        let mut octx =
            ffmpeg::format::output_as(temp_path, "mp4").map_err(|err| MediaError::EncodeFailed {
                message: format!("failed to open MP4 muxer at {}: {err}", temp_path.display()),
            })?;

        let needs_global_header = octx
            .format()
            .flags()
            .contains(ffmpeg::format::Flags::GLOBAL_HEADER);

        let fps_num = i32::try_from(config.frame_rate.num).map_err(|_| MediaError::EncodeFailed {
            message: "frame rate numerator overflows i32".to_string(),
        })?;
        let fps_den = i32::try_from(config.frame_rate.den).map_err(|_| MediaError::EncodeFailed {
            message: "frame rate denominator overflows i32".to_string(),
        })?;
        let encoder_time_base = ffmpeg::Rational(fps_den, fps_num);
        let fps_rational = ffmpeg::Rational(fps_num, fps_den);

        let mut ost = octx.add_stream(codec).map_err(|err| MediaError::EncodeFailed {
            message: format!("failed to add H.264 video stream: {err}"),
        })?;
        let stream_index = ost.index();

        let codec_ctx = ffmpeg::codec::context::Context::new_with_codec(codec);
        let mut video = codec_ctx
            .encoder()
            .video()
            .map_err(|err| MediaError::EncodeFailed {
                message: format!("failed to create H.264 encoder context: {err}"),
            })?;

        video.set_width(config.width);
        video.set_height(config.height);
        video.set_format(Pixel::YUV420P);
        video.set_time_base(encoder_time_base);
        video.set_frame_rate(Some(fps_rational));
        video.set_colorspace(FfSpace::BT709);
        video.set_color_range(FfRange::MPEG);
        let gop = (config.frame_rate.num / config.frame_rate.den.max(1)).clamp(1, 60);
        video.set_gop(gop);
        // Zero B-frames guarantees PTS == DTS and exact random-access frame seeking.
        video.set_max_b_frames(0);

        if needs_global_header {
            video.set_flags(ffmpeg::codec::Flags::GLOBAL_HEADER);
        }

        // Signal explicit BT.709 primaries and transfer characteristics in VUI/container metadata.
        // SAFETY: `video` owns a valid, non-null `AVCodecContext` before `open_with`.
        unsafe {
            let raw = video.as_mut_ptr();
            (*raw).color_primaries = ffmpeg::ffi::AVColorPrimaries::AVCOL_PRI_BT709;
            (*raw).color_trc = ffmpeg::ffi::AVColorTransferCharacteristic::AVCOL_TRC_BT709;
        }

        let mut encoder_opts = ffmpeg::Dictionary::new();
        if encoder_name == "libx264" {
            encoder_opts.set("crf", &config.crf.to_string());
            encoder_opts.set("preset", "fast");
            encoder_opts.set("profile", "high");
        } else {
            let pixels_per_sec = u64::from(config.width)
                .saturating_mul(u64::from(config.height))
                .saturating_mul(u64::from(config.frame_rate.num))
                / u64::from(config.frame_rate.den.max(1));
            let target_bps = pixels_per_sec.saturating_mul(4).clamp(1_000_000, 20_000_000);
            if let Ok(bps) = usize::try_from(target_bps) {
                video.set_bit_rate(bps);
            }
        }

        let opened_encoder =
            video
                .open_with(encoder_opts)
                .map_err(|err| MediaError::EncodeFailed {
                    message: format!("failed to open H.264 encoder `{encoder_name}`: {err}"),
                })?;

        ost.set_parameters(&opened_encoder);
        ost.set_time_base(encoder_time_base);
        ost.set_avg_frame_rate(fps_rational);

        // Optional AAC audio stream added before `write_header_with`.
        let pending_audio = match (config.audio, audio_codec) {
            (Some(audio_cfg), Some(a_codec)) => {
                let sample_rate_i32 =
                    i32::try_from(audio_cfg.sample_rate).map_err(|_| MediaError::EncodeFailed {
                        message: "audio sample_rate overflows i32".to_string(),
                    })?;
                let audio_enc_tb = ffmpeg::Rational(1, sample_rate_i32);

                let mut audio_ost =
                    octx.add_stream(a_codec)
                        .map_err(|err| MediaError::EncodeFailed {
                            message: format!("failed to add AAC audio stream: {err}"),
                        })?;
                let audio_stream_index = audio_ost.index();

                let audio_ctx = ffmpeg::codec::context::Context::new_with_codec(a_codec);
                let mut audio_enc =
                    audio_ctx
                        .encoder()
                        .audio()
                        .map_err(|err| MediaError::EncodeFailed {
                            message: format!("failed to create AAC encoder context: {err}"),
                        })?;

                audio_enc.set_rate(sample_rate_i32);
                audio_enc.set_channel_layout(ChannelLayout::STEREO);
                audio_enc.set_format(Sample::F32(SampleType::Planar));
                audio_enc.set_time_base(audio_enc_tb);
                audio_enc.set_bit_rate(audio_cfg.bit_rate as usize);
                if needs_global_header {
                    audio_enc.set_flags(ffmpeg::codec::Flags::GLOBAL_HEADER);
                }

                let opened_audio =
                    audio_enc
                        .open_with(ffmpeg::Dictionary::new())
                        .map_err(|err| MediaError::EncodeFailed {
                            message: format!(
                                "failed to open AAC encoder `{}`: {err}",
                                a_codec.name()
                            ),
                        })?;

                let frame_size = match opened_audio.frame_size() {
                    0 => 1024usize,
                    n => n as usize,
                };
                let caps = a_codec.capabilities();
                let supports_small_last_frame = caps.contains(ffmpeg::codec::Capabilities::SMALL_LAST_FRAME)
                    || caps.contains(ffmpeg::codec::Capabilities::VARIABLE_FRAME_SIZE);

                audio_ost.set_parameters(&opened_audio);
                audio_ost.set_time_base(audio_enc_tb);

                Some((
                    opened_audio,
                    audio_stream_index,
                    audio_enc_tb,
                    frame_size,
                    audio_cfg.sample_rate,
                    supports_small_last_frame,
                ))
            }
            _ => None,
        };

        let mut mux_opts = ffmpeg::Dictionary::new();
        mux_opts.set("movflags", "faststart");
        octx.write_header_with(mux_opts)
            .map_err(|err| MediaError::EncodeFailed {
                message: format!("failed to write MP4 header: {err}"),
            })?;

        let stream_time_base = octx
            .stream(stream_index)
            .ok_or_else(|| MediaError::EncodeFailed {
                message: "MP4 output stream vanished after write_header".to_string(),
            })?
            .time_base();

        let audio = match pending_audio {
            Some((
                opened_audio,
                audio_stream_index,
                audio_enc_tb,
                frame_size,
                sample_rate,
                supports_small_last_frame,
            )) => {
                let audio_stream_time_base = octx
                    .stream(audio_stream_index)
                    .ok_or_else(|| MediaError::EncodeFailed {
                        message: "MP4 audio stream vanished after write_header".to_string(),
                    })?
                    .time_base();
                Some(ActiveAudioMux {
                    encoder: opened_audio,
                    stream_index: audio_stream_index,
                    encoder_time_base: audio_enc_tb,
                    stream_time_base: audio_stream_time_base,
                    frame_size,
                    sample_rate,
                    supports_small_last_frame,
                    pending_interleaved: Vec::with_capacity(frame_size.saturating_mul(2)),
                    next_pts: 0,
                    samples_encoded: 0,
                })
            }
            None => None,
        };

        let mut yuv_frame = FfVideoFrame::new(Pixel::YUV420P, config.width, config.height);
        yuv_frame.set_color_space(FfSpace::BT709);
        yuv_frame.set_color_range(FfRange::MPEG);
        let uv_len = ((config.width as usize) / 2).saturating_mul((config.height as usize) / 2);

        Ok(ActiveFfmpegMux {
            octx,
            encoder: opened_encoder,
            stream_index,
            encoder_time_base,
            stream_time_base,
            yuv_frame,
            u_scratch: vec![128u8; uv_len],
            v_scratch: vec![128u8; uv_len],
            audio,
        })
    }

    fn emit_progress(&mut self) {
        if let Some(cb) = self.on_progress.as_mut() {
            cb(&self.progress);
        }
    }

    fn fail_with(&mut self, err: MediaError) -> MediaError {
        self.progress =
            ExportJobProgress::failed(self.frames_encoded, self.config.total_frames, err.to_string());
        self.emit_progress();
        // Close muxer and remove staged temp file immediately on error.
        self.mux = None;
        let _ = fs::remove_file(&self.temp_path);
        err
    }

    fn drain_packets(mux: &mut ActiveFfmpegMux) -> Result<(), MediaError> {
        let mut packet = ffmpeg::Packet::empty();
        loop {
            match mux.encoder.receive_packet(&mut packet) {
                Ok(()) => {
                    packet.set_stream(mux.stream_index);
                    if packet.duration() <= 0 {
                        packet.set_duration(1);
                    }
                    packet.rescale_ts(mux.encoder_time_base, mux.stream_time_base);
                    packet
                        .write_interleaved(&mut mux.octx)
                        .map_err(|err| MediaError::EncodeFailed {
                            message: format!("failed to mux H.264 packet: {err}"),
                        })?;
                }
                Err(ffmpeg::Error::Other { errno }) if errno == ffmpeg::ffi::EAGAIN => {
                    return Ok(());
                }
                Err(ffmpeg::Error::Eof) => {
                    return Ok(());
                }
                Err(err) => {
                    return Err(MediaError::EncodeFailed {
                        message: format!("H.264 encoder receive_packet failed: {err}"),
                    });
                }
            }
        }
    }

    fn drain_audio_packets(
        octx: &mut ffmpeg::format::context::Output,
        encoder: &mut ffmpeg::encoder::audio::Encoder,
        stream_index: usize,
        encoder_time_base: ffmpeg::Rational,
        stream_time_base: ffmpeg::Rational,
    ) -> Result<(), MediaError> {
        let mut packet = ffmpeg::Packet::empty();
        loop {
            match encoder.receive_packet(&mut packet) {
                Ok(()) => {
                    packet.set_stream(stream_index);
                    packet.rescale_ts(encoder_time_base, stream_time_base);
                    packet
                        .write_interleaved(octx)
                        .map_err(|err| MediaError::EncodeFailed {
                            message: format!("failed to mux AAC audio packet: {err}"),
                        })?;
                }
                Err(ffmpeg::Error::Other { errno }) if errno == ffmpeg::ffi::EAGAIN => {
                    return Ok(());
                }
                Err(ffmpeg::Error::Eof) => {
                    return Ok(());
                }
                Err(err) => {
                    return Err(MediaError::EncodeFailed {
                        message: format!("AAC encoder receive_packet failed: {err}"),
                    });
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn send_audio_frame_chunk(
        octx: &mut ffmpeg::format::context::Output,
        encoder: &mut ffmpeg::encoder::audio::Encoder,
        stream_index: usize,
        encoder_time_base: ffmpeg::Rational,
        stream_time_base: ffmpeg::Rational,
        sample_rate: u32,
        next_pts: &mut i64,
        samples_encoded: &mut u64,
        interleaved: &[f32],
        padded_samples: usize,
    ) -> Result<(), MediaError> {
        let mut frame = FfAudioFrame::new(
            Sample::F32(SampleType::Planar),
            padded_samples,
            ChannelLayout::STEREO,
        );
        if frame.planes() < 2 || frame.format() != Sample::F32(SampleType::Planar) {
            return Err(MediaError::EncodeFailed {
                message: "failed to allocate planar stereo audio frame for AAC encoding"
                    .to_string(),
            });
        }
        frame.set_rate(sample_rate);
        frame.set_pts(Some(*next_pts));

        let input_frames = interleaved.len() / 2;
        {
            let left = frame.plane_mut::<f32>(0);
            for (i, dst) in left.iter_mut().take(padded_samples).enumerate() {
                *dst = if i < input_frames {
                    let s = interleaved.get(i.saturating_mul(2)).copied().unwrap_or(0.0);
                    soft_clip_sample(f64::from(s))
                } else {
                    0.0
                };
            }
        }
        {
            let right = frame.plane_mut::<f32>(1);
            for (i, dst) in right.iter_mut().take(padded_samples).enumerate() {
                *dst = if i < input_frames {
                    let s = interleaved
                        .get(i.saturating_mul(2).saturating_add(1))
                        .copied()
                        .unwrap_or(0.0);
                    soft_clip_sample(f64::from(s))
                } else {
                    0.0
                };
            }
        }

        encoder
            .send_frame(&frame)
            .map_err(|err| MediaError::EncodeFailed {
                message: format!("AAC encoder send_frame failed: {err}"),
            })?;

        let sent_i64 = i64::try_from(padded_samples).map_err(|_| MediaError::EncodeFailed {
            message: "audio frame sample count overflowed i64 PTS".to_string(),
        })?;
        *next_pts = next_pts
            .checked_add(sent_i64)
            .ok_or_else(|| MediaError::EncodeFailed {
                message: "audio PTS overflowed i64".to_string(),
            })?;
        *samples_encoded = samples_encoded
            .saturating_add(u64::try_from(input_frames).unwrap_or(0));

        Self::drain_audio_packets(
            octx,
            encoder,
            stream_index,
            encoder_time_base,
            stream_time_base,
        )
    }
}

impl VideoFrameEncoder for FfmpegH264Mp4Encoder {
    fn encode_rgba_frame(&mut self, rgba8: &[u8], frame_index: u64) -> Result<(), MediaError> {
        let expected_len = (self.config.width as usize)
            .checked_mul(self.config.height as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or(MediaError::InvalidDimensions {
                width: self.config.width,
                height: self.config.height,
            })?;
        if rgba8.len() != expected_len {
            return Err(self.fail_with(MediaError::EncodeFailed {
                message: format!(
                    "RGBA frame buffer length {} does not match expected {} bytes for {}x{}",
                    rgba8.len(),
                    expected_len,
                    self.config.width,
                    self.config.height
                ),
            }));
        }
        if frame_index != self.frames_encoded {
            return Err(self.fail_with(MediaError::EncodeFailed {
                message: format!(
                    "out-of-order frame index {frame_index} (expected {})",
                    self.frames_encoded
                ),
            }));
        }
        if frame_index >= self.config.total_frames {
            return Err(self.fail_with(MediaError::EncodeFailed {
                message: format!(
                    "frame index {frame_index} exceeds configured total_frames {}",
                    self.config.total_frames
                ),
            }));
        }
        let pts = match i64::try_from(frame_index) {
            Ok(v) => v,
            Err(_) => {
                return Err(self.fail_with(MediaError::EncodeFailed {
                    message: "frame index overflowed i64 PTS".to_string(),
                }));
            }
        };

        let width = self.config.width;
        let height = self.config.height;

        let Some(mux) = self.mux.as_mut() else {
            return Err(self.fail_with(MediaError::EncodeFailed {
                message: "encoder is no longer active".to_string(),
            }));
        };

        if let Err(err) = write_rgba8_to_bt709_yuv420p(
            rgba8,
            width,
            height,
            &mut mux.yuv_frame,
            &mut mux.u_scratch,
            &mut mux.v_scratch,
        ) {
            return Err(self.fail_with(err));
        }
        mux.yuv_frame.set_pts(Some(pts));
        mux.yuv_frame.set_color_space(FfSpace::BT709);
        mux.yuv_frame.set_color_range(FfRange::MPEG);

        if let Err(err) = mux.encoder.send_frame(&mux.yuv_frame) {
            return Err(self.fail_with(MediaError::EncodeFailed {
                message: format!("H.264 encoder send_frame failed at frame {frame_index}: {err}"),
            }));
        }

        if let Err(err) = Self::drain_packets(mux) {
            return Err(self.fail_with(err));
        }

        self.frames_encoded = self.frames_encoded.saturating_add(1);
        self.progress = ExportJobProgress::running(self.frames_encoded, self.config.total_frames);
        self.emit_progress();
        Ok(())
    }

    fn encode_audio_pcm_f32(&mut self, interleaved_stereo: &[f32]) -> Result<(), MediaError> {
        if !interleaved_stereo
            .len()
            .is_multiple_of(usize::from(TARGET_AUDIO_CHANNELS))
        {
            return Err(self.fail_with(MediaError::EncodeFailed {
                message: format!(
                    "interleaved stereo PCM length {} must be even",
                    interleaved_stereo.len()
                ),
            }));
        }
        if interleaved_stereo.iter().any(|s| !s.is_finite()) {
            return Err(self.fail_with(MediaError::EncodeFailed {
                message: "audio PCM buffer contains non-finite (NaN/Inf) samples".to_string(),
            }));
        }
        if interleaved_stereo.is_empty() {
            return Ok(());
        }

        let Some(mux) = self.mux.as_mut() else {
            return Err(self.fail_with(MediaError::EncodeFailed {
                message: "encoder is no longer active".to_string(),
            }));
        };
        let Some(audio) = mux.audio.as_mut() else {
            return Err(self.fail_with(MediaError::EncodeFailed {
                message: "audio stream is not enabled in Mp4EncodeConfig".to_string(),
            }));
        };

        audio.pending_interleaved.extend_from_slice(interleaved_stereo);
        let chunk_floats = audio.frame_size.saturating_mul(2);
        let mut consumed = 0usize;
        while audio.pending_interleaved.len().saturating_sub(consumed) >= chunk_floats {
            let chunk_end = consumed.saturating_add(chunk_floats);
            let Some(chunk_slice) = audio.pending_interleaved.get(consumed..chunk_end) else {
                break;
            };
            if let Err(err) = Self::send_audio_frame_chunk(
                &mut mux.octx,
                &mut audio.encoder,
                audio.stream_index,
                audio.encoder_time_base,
                audio.stream_time_base,
                audio.sample_rate,
                &mut audio.next_pts,
                &mut audio.samples_encoded,
                chunk_slice,
                audio.frame_size,
            ) {
                return Err(self.fail_with(err));
            }
            consumed = chunk_end;
        }
        if consumed > 0 {
            audio.pending_interleaved.drain(..consumed);
        }
        Ok(())
    }

    fn progress(&self) -> ExportJobProgress {
        self.progress.clone()
    }

    fn finish(mut self: Box<Self>) -> Result<Mp4EncodeReport, MediaError> {
        if self.frames_encoded == 0 {
            return Err(self.fail_with(MediaError::EncodeFailed {
                message: "cannot finish MP4 export with 0 encoded frames".to_string(),
            }));
        }

        let Some(mut mux) = self.mux.take() else {
            return Err(self.fail_with(MediaError::EncodeFailed {
                message: "encoder was already closed or failed".to_string(),
            }));
        };

        if let Err(err) = mux.encoder.send_eof() {
            drop(mux);
            return Err(self.fail_with(MediaError::EncodeFailed {
                message: format!("H.264 encoder send_eof failed: {err}"),
            }));
        }

        if let Err(err) = Self::drain_packets(&mut mux) {
            drop(mux);
            return Err(self.fail_with(err));
        }

        let mut audio_samples_encoded = 0u64;
        if let Some(mut audio) = mux.audio.take() {
            if audio.samples_encoded == 0 && audio.pending_interleaved.is_empty() {
                drop(audio);
                drop(mux);
                return Err(self.fail_with(MediaError::EncodeFailed {
                    message: "cannot finish audio-enabled MP4 export with 0 encoded audio samples"
                        .to_string(),
                }));
            }
            if !audio.pending_interleaved.is_empty() {
                let remaining_frames = audio.pending_interleaved.len() / 2;
                let frame_samples = if audio.supports_small_last_frame {
                    remaining_frames
                } else {
                    audio.frame_size
                };
                if let Err(err) = Self::send_audio_frame_chunk(
                    &mut mux.octx,
                    &mut audio.encoder,
                    audio.stream_index,
                    audio.encoder_time_base,
                    audio.stream_time_base,
                    audio.sample_rate,
                    &mut audio.next_pts,
                    &mut audio.samples_encoded,
                    &audio.pending_interleaved,
                    frame_samples,
                ) {
                    drop(audio);
                    drop(mux);
                    return Err(self.fail_with(err));
                }
                audio.pending_interleaved.clear();
            }
            if let Err(err) = audio.encoder.send_eof() {
                drop(audio);
                drop(mux);
                return Err(self.fail_with(MediaError::EncodeFailed {
                    message: format!("AAC encoder send_eof failed: {err}"),
                }));
            }
            if let Err(err) = Self::drain_audio_packets(
                &mut mux.octx,
                &mut audio.encoder,
                audio.stream_index,
                audio.encoder_time_base,
                audio.stream_time_base,
            ) {
                drop(audio);
                drop(mux);
                return Err(self.fail_with(err));
            }
            audio_samples_encoded = audio.samples_encoded;
        }

        if let Err(err) = mux.octx.write_trailer() {
            drop(mux);
            return Err(self.fail_with(MediaError::EncodeFailed {
                message: format!("failed to write MP4 trailer: {err}"),
            }));
        }

        // Explicitly drop muxer and encoder so FFmpeg flushes and closes the staged temp file.
        drop(mux);

        // Re-verify parent directory and target destination remain safe before atomic rename.
        if let Err(err) = verify_export_parent_unchanged(&self.root_check, &self.parent_dir) {
            return Err(self.fail_with(err));
        }
        if let Err(err) = verify_final_target_not_symlink_or_dir(&self.final_path) {
            return Err(self.fail_with(err));
        }

        if let Err(source) = fs::rename(&self.temp_path, &self.final_path) {
            return Err(self.fail_with(MediaError::Io {
                path: self.final_path.clone(),
                source,
            }));
        }

        self.finalized = true;
        self.progress = ExportJobProgress::completed(self.frames_encoded);
        self.emit_progress();

        Ok(Mp4EncodeReport {
            output_path: self.final_path.clone(),
            width: self.config.width,
            height: self.config.height,
            frame_rate: self.config.frame_rate,
            frames_encoded: self.frames_encoded,
            encoder_name: self.encoder_name.clone(),
            audio_encoder_name: self.audio_encoder_name.clone(),
            audio_samples_encoded,
            progress: self.progress.clone(),
        })
    }
}

impl Drop for FfmpegH264Mp4Encoder {
    fn drop(&mut self) {
        // Always drop FFmpeg handles before unlinking the staged temporary file.
        self.mux = None;
        if !self.finalized {
            let _ = fs::remove_file(&self.temp_path);
        }
    }
}

fn reserve_staged_temp_mp4(parent_dir: &Path) -> Result<PathBuf, MediaError> {
    const MAX_ATTEMPTS: usize = 16;
    let pid = std::process::id();

    for _ in 0..MAX_ATTEMPTS {
        let seq = EXPORT_TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let nonce = random_temp_nonce_hex()?;
        let temp_path = parent_dir.join(format!(".zonda-export-{pid}-{seq}-{nonce}.tmp.mp4"));
        match create_staged_temp_file_at(&temp_path) {
            Ok(()) => return Ok(temp_path),
            Err(MediaError::Io { source, .. }) if source.kind() == ErrorKind::AlreadyExists => {
                continue;
            }
            Err(err) => return Err(err),
        }
    }

    Err(MediaError::EncodeFailed {
        message: "failed to reserve unique staged MP4 temp file after retries".to_string(),
    })
}

/// Atomically creates a brand-new regular file at `temp_path` using `O_CREAT | O_EXCL`
/// (`create_new(true)`), failing with `AlreadyExists` on any existing file, symlink, or dangling
/// symlink so FFmpeg's `avio` never follows a pre-planted symlink.
fn create_staged_temp_file_at(temp_path: &Path) -> Result<(), MediaError> {
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(temp_path)
        .map_err(|source| MediaError::Io {
            path: temp_path.to_path_buf(),
            source,
        })?;
    drop(file);

    let meta = fs::symlink_metadata(temp_path).map_err(|source| MediaError::Io {
        path: temp_path.to_path_buf(),
        source,
    })?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(MediaError::Doc(DocError::PathTraversal {
            path: temp_path.to_path_buf(),
        }));
    }
    Ok(())
}

fn random_temp_nonce_hex() -> Result<String, MediaError> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|err| MediaError::EncodeFailed {
        message: format!("failed to generate random export staging nonce: {err}"),
    })?;
    let mut hex = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Ok(hex)
}

fn select_h264_encoder() -> Result<ffmpeg::Codec, MediaError> {
    for name in ["libx264", "libopenh264"] {
        if let Some(codec) = ffmpeg::encoder::find_by_name(name) {
            return Ok(codec);
        }
    }
    ffmpeg::encoder::find(ffmpeg::codec::Id::H264).ok_or_else(|| MediaError::EncodeFailed {
        message: "no H.264 encoder (libx264 / libopenh264 / h264) available in FFmpeg runtime"
            .to_string(),
    })
}

fn select_aac_encoder() -> Result<ffmpeg::Codec, MediaError> {
    for name in ["aac", "libfdk_aac"] {
        if let Some(codec) = ffmpeg::encoder::find_by_name(name) {
            return Ok(codec);
        }
    }
    ffmpeg::encoder::find(ffmpeg::codec::Id::AAC).ok_or_else(|| MediaError::EncodeFailed {
        message: "no AAC encoder available in FFmpeg runtime".to_string(),
    })
}

/// Converts tightly packed straight sRGB RGBA8 into BT.709 limited-range planar `YUV420P`,
/// exact mathematical inverse of `zonda-render`'s `yuv420p.wgsl`, reusing pre-allocated chroma
/// scratch buffers for zero per-frame heap allocations.
fn write_rgba8_to_bt709_yuv420p(
    rgba8: &[u8],
    width: u32,
    height: u32,
    dst: &mut FfVideoFrame,
    u_tmp: &mut Vec<u8>,
    v_tmp: &mut Vec<u8>,
) -> Result<(), MediaError> {
    let w = width as usize;
    let h = height as usize;
    let uv_w = w / 2;
    let uv_h = h / 2;

    let y_stride = dst.stride(0);
    let u_stride = dst.stride(1);
    let v_stride = dst.stride(2);
    if y_stride < w || u_stride < uv_w || v_stride < uv_w {
        return Err(MediaError::EncodeFailed {
            message: format!(
                "FFmpeg YUV420P frame strides ({y_stride}, {u_stride}, {v_stride}) smaller than {w}x{h}"
            ),
        });
    }

    // 1. Write full-resolution luma (Y) plane.
    {
        let y_plane = dst.data_mut(0);
        for row in 0..h {
            let src_row_start = row.saturating_mul(w).saturating_mul(4);
            let src_row = rgba8
                .get(src_row_start..src_row_start.saturating_add(w.saturating_mul(4)))
                .ok_or_else(|| MediaError::EncodeFailed {
                    message: "source RGBA row out of bounds".to_string(),
                })?;
            let dst_row_start = row.saturating_mul(y_stride);
            let dst_row = y_plane
                .get_mut(dst_row_start..dst_row_start.saturating_add(w))
                .ok_or_else(|| MediaError::EncodeFailed {
                    message: "destination Y plane row out of bounds".to_string(),
                })?;

            for (dst_y, &[r_u8, g_u8, b_u8, a_u8]) in
                dst_row.iter_mut().zip(src_row.as_chunks::<4>().0.iter())
            {
                let (r, g, b) = straight_rgba_to_rgb_over_black(r_u8, g_u8, b_u8, a_u8);
                let y_norm = 0.2126 * r + 0.7152 * g + 0.0722 * b;
                *dst_y = (16.0 + 219.0 * y_norm).round().clamp(16.0, 235.0) as u8;
            }
        }
    }

    // 2. Compute 2x2 box-averaged BT.709 Cb (U) and Cr (V) chroma planes in reusable scratch buffers.
    let uv_len = uv_w.saturating_mul(uv_h);
    u_tmp.resize(uv_len, 128);
    v_tmp.resize(uv_len, 128);

    for by in 0..uv_h {
        let r0 = by.saturating_mul(2);
        let r1 = r0.saturating_add(1);
        let row0_start = r0.saturating_mul(w).saturating_mul(4);
        let row1_start = r1.saturating_mul(w).saturating_mul(4);
        let row0 = rgba8
            .get(row0_start..row0_start.saturating_add(w.saturating_mul(4)))
            .ok_or_else(|| MediaError::EncodeFailed {
                message: "source RGBA even row out of bounds".to_string(),
            })?;
        let row1 = rgba8
            .get(row1_start..row1_start.saturating_add(w.saturating_mul(4)))
            .ok_or_else(|| MediaError::EncodeFailed {
                message: "source RGBA odd row out of bounds".to_string(),
            })?;
        let row0_px = row0.as_chunks::<4>().0;
        let row1_px = row1.as_chunks::<4>().0;

        let uv_row_start = by.saturating_mul(uv_w);
        let u_row = u_tmp
            .get_mut(uv_row_start..uv_row_start.saturating_add(uv_w))
            .ok_or_else(|| MediaError::EncodeFailed {
                message: "staging U row out of bounds".to_string(),
            })?;
        let v_row = v_tmp
            .get_mut(uv_row_start..uv_row_start.saturating_add(uv_w))
            .ok_or_else(|| MediaError::EncodeFailed {
                message: "staging V row out of bounds".to_string(),
            })?;

        for bx in 0..uv_w {
            let c0 = bx.saturating_mul(2);
            let c1 = c0.saturating_add(1);
            let p00 = row0_px.get(c0).copied().unwrap_or([0, 0, 0, 255]);
            let p01 = row0_px.get(c1).copied().unwrap_or([0, 0, 0, 255]);
            let p10 = row1_px.get(c0).copied().unwrap_or([0, 0, 0, 255]);
            let p11 = row1_px.get(c1).copied().unwrap_or([0, 0, 0, 255]);

            let (r00, g00, b00) = straight_rgba_to_rgb_over_black(p00[0], p00[1], p00[2], p00[3]);
            let (r01, g01, b01) = straight_rgba_to_rgb_over_black(p01[0], p01[1], p01[2], p01[3]);
            let (r10, g10, b10) = straight_rgba_to_rgb_over_black(p10[0], p10[1], p10[2], p10[3]);
            let (r11, g11, b11) = straight_rgba_to_rgb_over_black(p11[0], p11[1], p11[2], p11[3]);

            let r = 0.25 * (r00 + r01 + r10 + r11);
            let g = 0.25 * (g00 + g01 + g10 + g11);
            let b = 0.25 * (b00 + b01 + b10 + b11);

            let y_norm = 0.2126 * r + 0.7152 * g + 0.0722 * b;
            let cb_norm = (b - y_norm) / 1.8556;
            let cr_norm = (r - y_norm) / 1.5748;

            if let Some(u_cell) = u_row.get_mut(bx) {
                *u_cell = (128.0 + 224.0 * cb_norm).round().clamp(16.0, 240.0) as u8;
            }
            if let Some(v_cell) = v_row.get_mut(bx) {
                *v_cell = (128.0 + 224.0 * cr_norm).round().clamp(16.0, 240.0) as u8;
            }
        }
    }

    copy_packed_plane_to_strided(u_tmp, uv_w, uv_h, dst.data_mut(1), u_stride)?;
    copy_packed_plane_to_strided(v_tmp, uv_w, uv_h, dst.data_mut(2), v_stride)?;
    Ok(())
}

fn reject_existing_directory(path: &Path) -> Result<(), MediaError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(MediaError::Doc(DocError::PathTraversal {
                    path: path.to_path_buf(),
                }));
            }
            if meta.is_dir() {
                return Err(MediaError::EncodeFailed {
                    message: format!("export destination {} is a directory", path.display()),
                });
            }
            Ok(())
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(MediaError::Io {
            path: path.to_path_buf(),
            source,
        }),
    }
}

fn verify_final_target_not_symlink_or_dir(path: &Path) -> Result<(), MediaError> {
    reject_existing_directory(path)
}

#[inline]
fn straight_rgba_to_rgb_over_black(r: u8, g: u8, b: u8, a: u8) -> (f32, f32, f32) {
    let rf = f32::from(r) / 255.0;
    let gf = f32::from(g) / 255.0;
    let bf = f32::from(b) / 255.0;
    if a == 255 {
        (rf, gf, bf)
    } else {
        let af = f32::from(a) / 255.0;
        (rf * af, gf * af, bf * af)
    }
}

fn copy_packed_plane_to_strided(
    src: &[u8],
    row_width: usize,
    rows: usize,
    dst: &mut [u8],
    dst_stride: usize,
) -> Result<(), MediaError> {
    for row in 0..rows {
        let src_start = row.saturating_mul(row_width);
        let dst_start = row.saturating_mul(dst_stride);
        let src_slice = src
            .get(src_start..src_start.saturating_add(row_width))
            .ok_or_else(|| MediaError::EncodeFailed {
                message: "packed chroma row out of bounds".to_string(),
            })?;
        let dst_slice = dst
            .get_mut(dst_start..dst_start.saturating_add(row_width))
            .ok_or_else(|| MediaError::EncodeFailed {
                message: "strided chroma row out of bounds".to_string(),
            })?;
        dst_slice.copy_from_slice(src_slice);
    }
    Ok(())
}

fn ensure_project_export_parent_dirs(
    canonical_project: &Path,
    parent_dir: &Path,
) -> Result<(), MediaError> {
    let expected_exports = canonical_project.join(EXPORTS_DIR_NAME);
    if !parent_dir.starts_with(&expected_exports) {
        return Err(MediaError::Doc(DocError::PathTraversal {
            path: parent_dir.to_path_buf(),
        }));
    }
    fs::create_dir_all(parent_dir).map_err(|source| MediaError::Io {
        path: parent_dir.to_path_buf(),
        source,
    })?;
    verify_export_parent_unchanged(
        &ExportRootCheck::ProjectExports(canonical_project.to_path_buf()),
        parent_dir,
    )
}

fn ensure_explicit_export_parent_dirs(
    output_dir: &Path,
    parent_dir: &Path,
) -> Result<PathBuf, MediaError> {
    fs::create_dir_all(output_dir).map_err(|source| MediaError::Io {
        path: output_dir.to_path_buf(),
        source,
    })?;
    let canonical_base = fs::canonicalize(output_dir).map_err(|source| MediaError::Io {
        path: output_dir.to_path_buf(),
        source,
    })?;
    if !parent_dir.starts_with(&canonical_base) {
        return Err(MediaError::Doc(DocError::PathTraversal {
            path: parent_dir.to_path_buf(),
        }));
    }
    fs::create_dir_all(parent_dir).map_err(|source| MediaError::Io {
        path: parent_dir.to_path_buf(),
        source,
    })?;
    verify_export_parent_unchanged(
        &ExportRootCheck::ExplicitDir(canonical_base.clone()),
        parent_dir,
    )?;
    Ok(canonical_base)
}

fn verify_export_parent_unchanged(
    root_check: &ExportRootCheck,
    parent_dir: &Path,
) -> Result<(), MediaError> {
    let canonical_parent = fs::canonicalize(parent_dir).map_err(|source| MediaError::Io {
        path: parent_dir.to_path_buf(),
        source,
    })?;
    match root_check {
        ExportRootCheck::ProjectExports(canonical_project) => {
            let expected_exports = canonical_project.join(EXPORTS_DIR_NAME);
            let canonical_exports =
                fs::canonicalize(&expected_exports).map_err(|source| MediaError::Io {
                    path: expected_exports,
                    source,
                })?;
            if !canonical_exports.starts_with(canonical_project)
                || !canonical_parent.starts_with(&canonical_exports)
            {
                return Err(MediaError::Doc(DocError::PathTraversal {
                    path: parent_dir.to_path_buf(),
                }));
            }
        }
        ExportRootCheck::ExplicitDir(canonical_base) => {
            if !canonical_parent.starts_with(canonical_base) {
                return Err(MediaError::Doc(DocError::PathTraversal {
                    path: parent_dir.to_path_buf(),
                }));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_job_progress_roundtrips_json_and_tracks_terminal_states() {
        let queued = ExportJobProgress::queued(30);
        assert!(!queued.is_terminal());
        let running = ExportJobProgress::running(15, 30);
        assert!(!running.is_terminal());
        let completed = ExportJobProgress::completed(30);
        assert!(completed.is_terminal());
        let failed = ExportJobProgress::failed(12, 30, "disk full");
        assert!(failed.is_terminal());
        assert_eq!(failed.error.as_deref(), Some("disk full"));
        let cancelled = ExportJobProgress::cancelled(8, 30);
        assert!(cancelled.is_terminal());
    }

    #[test]
    fn mp4_encode_config_rejects_odd_zero_and_out_of_range_values() {
        assert!(Mp4EncodeConfig::new(128, 96, FrameRate::FPS_30, 30).validate().is_ok());
        assert!(Mp4EncodeConfig::new(127, 96, FrameRate::FPS_30, 30).validate().is_err());
        assert!(Mp4EncodeConfig::new(128, 95, FrameRate::FPS_30, 30).validate().is_err());
        assert!(Mp4EncodeConfig::new(0, 96, FrameRate::FPS_30, 30).validate().is_err());
        assert!(Mp4EncodeConfig::new(128, 96, FrameRate::FPS_30, 0).validate().is_err());
        let mut bad_crf = Mp4EncodeConfig::new(128, 96, FrameRate::FPS_30, 30);
        bad_crf.crf = 52;
        assert!(bad_crf.validate().is_err());
    }

    #[cfg(unix)]
    #[test]
    fn create_staged_temp_file_rejects_existing_and_dangling_symlinks_without_mutating_target() {
        use std::os::unix::fs::symlink;

        let tmp = tempfile::TempDir::new().expect("tempdir");
        let victim = tmp.path().join("victim.mp4");
        fs::write(&victim, b"precious source bytes").expect("write victim");

        let link_to_victim = tmp.path().join("staged-link.tmp.mp4");
        symlink(&victim, &link_to_victim).expect("symlink to victim");
        let err = create_staged_temp_file_at(&link_to_victim)
            .expect_err("create_new must reject symlink to existing file");
        assert!(matches!(
            err,
            MediaError::Io { source, .. } if source.kind() == ErrorKind::AlreadyExists
        ));
        assert_eq!(
            fs::read(&victim).expect("read victim"),
            b"precious source bytes"
        );

        let dangling_target = tmp.path().join("does-not-exist-yet.mp4");
        let dangling_link = tmp.path().join("dangling.tmp.mp4");
        symlink(&dangling_target, &dangling_link).expect("dangling symlink");
        let err = create_staged_temp_file_at(&dangling_link)
            .expect_err("create_new must reject dangling symlink");
        assert!(matches!(
            err,
            MediaError::Io { source, .. } if source.kind() == ErrorKind::AlreadyExists
        ));
        assert!(
            !dangling_target.exists(),
            "dangling symlink target must never be created"
        );
    }
}
