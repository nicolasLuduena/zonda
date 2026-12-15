use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use ffmpeg_next as ffmpeg;
use ffmpeg_next::ChannelLayout;
use ffmpeg_next::format::sample::{Sample, Type as SampleType};
use ffmpeg_next::frame::Audio as FfAudioFrame;
use ffmpeg_next::software::resampling::Context as ResampleContext;
use zonda_doc::validate_no_traversal;
use zonda_time::Ticks;

use crate::decode::ensure_ffmpeg_initialized;
use crate::error::MediaError;

/// Canonical Whisper audio sample rate (16 kHz).
pub const WHISPER_AUDIO_SAMPLE_RATE: u32 = 16_000;

/// Canonical Whisper audio channel count (mono).
pub const WHISPER_AUDIO_CHANNELS: u16 = 1;

/// Maximum extracted PCM16 audio byte size allowed from a single media file (512 MiB).
pub const MAX_EXTRACTED_AUDIO_BYTES: u64 = 512 * 1024 * 1024;

const WAV_HEADER_BYTES: usize = 44;
static AUDIO_TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Metadata describing an extracted 16 kHz mono PCM16 WAV file produced by [`extract_audio_to_wav`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioExtractReport {
    pub wav_path: PathBuf,
    pub sample_rate: u32,
    pub channels: u16,
    pub sample_count: u64,
    pub duration: Ticks,
}

/// Decodes the best audio stream of `source_path` read-only via `ffmpeg-next`, resamples to
/// 16 kHz mono signed 16-bit PCM, and writes a standard RIFF/WAVE file atomically to
/// `output_wav_path` without mutating `source_path`.
pub fn extract_audio_to_wav(
    source_path: &Path,
    output_wav_path: &Path,
) -> Result<AudioExtractReport, MediaError> {
    extract_audio_to_wav_with_limit(source_path, output_wav_path, MAX_EXTRACTED_AUDIO_BYTES)
}

/// Same as [`extract_audio_to_wav`] with an explicit maximum extracted PCM byte bound.
pub fn extract_audio_to_wav_with_limit(
    source_path: &Path,
    output_wav_path: &Path,
    max_pcm_bytes: u64,
) -> Result<AudioExtractReport, MediaError> {
    validate_no_traversal(source_path)?;
    validate_no_traversal(output_wav_path)?;
    ensure_ffmpeg_initialized()?;

    let meta = fs::metadata(source_path).map_err(|source| MediaError::Io {
        path: source_path.to_path_buf(),
        source,
    })?;
    if !meta.is_file() || meta.len() == 0 {
        return Err(MediaError::OpenFailed {
            path: source_path.to_path_buf(),
            message: "expected a non-empty regular media file".to_string(),
        });
    }

    let parent_dir = output_wav_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent_dir).map_err(|source| MediaError::Io {
        path: parent_dir.to_path_buf(),
        source,
    })?;

    let mut ictx = ffmpeg::format::input(source_path).map_err(|err| MediaError::OpenFailed {
        path: source_path.to_path_buf(),
        message: err.to_string(),
    })?;

    let (audio_stream_idx, mut decoder) = {
        let stream = ictx
            .streams()
            .best(ffmpeg::media::Type::Audio)
            .ok_or_else(|| MediaError::NoAudioStream {
                path: source_path.to_path_buf(),
            })?;
        let idx = stream.index();
        let codec_ctx = ffmpeg::codec::context::Context::from_parameters(stream.parameters())
            .map_err(|err| MediaError::OpenFailed {
                path: source_path.to_path_buf(),
                message: err.to_string(),
            })?;
        let dec = codec_ctx
            .decoder()
            .audio()
            .map_err(|err| MediaError::OpenFailed {
                path: source_path.to_path_buf(),
                message: err.to_string(),
            })?;
        (idx, dec)
    };

    let temp_wav_path = create_unique_temp_wav_path(parent_dir);
    let mut temp_guard = TempFileGuard::new(temp_wav_path.clone());

    let sample_count = {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&temp_wav_path)
            .map_err(|source| MediaError::Io {
                path: temp_wav_path.clone(),
                source,
            })?;
        let mut writer = BufWriter::new(file);
        // Reserve 44 bytes for the final RIFF/WAVE header.
        writer
            .write_all(&[0u8; WAV_HEADER_BYTES])
            .map_err(|source| MediaError::Io {
                path: temp_wav_path.clone(),
                source,
            })?;

        let mut resampler: Option<(Sample, ChannelLayout, u32, ResampleContext)> = None;
        let mut decoded = FfAudioFrame::empty();
        let mut total_pcm_bytes: u64 = 0;

        for (stream, packet) in ictx.packets() {
            if stream.index() != audio_stream_idx {
                continue;
            }
            if let Err(err) = decoder.send_packet(&packet) {
                return Err(MediaError::DecodeFailed {
                    message: format!("failed to send audio packet to decoder: {err}"),
                });
            }
            drain_decoded_audio_frames(
                &mut decoder,
                &mut decoded,
                &mut resampler,
                &mut writer,
                &temp_wav_path,
                &mut total_pcm_bytes,
                max_pcm_bytes,
            )?;
        }

        let _ = decoder.send_eof();
        drain_decoded_audio_frames(
            &mut decoder,
            &mut decoded,
            &mut resampler,
            &mut writer,
            &temp_wav_path,
            &mut total_pcm_bytes,
            max_pcm_bytes,
        )?;

        if let Some((_, _, _, ctx)) = &mut resampler {
            loop {
                let mut resampled = new_whisper_pcm16_frame();
                let delay = ctx.flush(&mut resampled).map_err(|err| MediaError::DecodeFailed {
                    message: format!("audio resampler flush failed: {err}"),
                })?;
                if resampled.samples() == 0 {
                    break;
                }
                write_pcm16_frame(
                    &resampled,
                    &mut writer,
                    &temp_wav_path,
                    &mut total_pcm_bytes,
                    max_pcm_bytes,
                )?;
                if delay.is_none() {
                    break;
                }
            }
        }

        if total_pcm_bytes == 0 {
            return Err(MediaError::DecodeFailed {
                message: "audio stream produced zero decodable samples".to_string(),
            });
        }

        let data_size_u32 = u32::try_from(total_pcm_bytes).map_err(|_| {
            MediaError::AudioLimitExceeded {
                actual: total_pcm_bytes,
                max: u64::from(u32::MAX),
            }
        })?;
        let header = build_wav_header(
            WHISPER_AUDIO_SAMPLE_RATE,
            WHISPER_AUDIO_CHANNELS,
            16,
            data_size_u32,
        );

        writer.flush().map_err(|source| MediaError::Io {
            path: temp_wav_path.clone(),
            source,
        })?;
        let mut inner = writer.into_inner().map_err(|err| MediaError::Io {
            path: temp_wav_path.clone(),
            source: err.into_error(),
        })?;
        inner
            .seek(SeekFrom::Start(0))
            .map_err(|source| MediaError::Io {
                path: temp_wav_path.clone(),
                source,
            })?;
        inner.write_all(&header).map_err(|source| MediaError::Io {
            path: temp_wav_path.clone(),
            source,
        })?;
        inner.flush().map_err(|source| MediaError::Io {
            path: temp_wav_path.clone(),
            source,
        })?;

        total_pcm_bytes / 2
    };

    fs::rename(&temp_wav_path, output_wav_path).map_err(|source| MediaError::Io {
        path: output_wav_path.to_path_buf(),
        source,
    })?;
    temp_guard.disarm();

    let samples_i64 = i64::try_from(sample_count).map_err(|_| zonda_time::TimeError::Overflow)?;
    let duration = Ticks::from_time_base(samples_i64, 1, i64::from(WHISPER_AUDIO_SAMPLE_RATE))?;

    Ok(AudioExtractReport {
        wav_path: output_wav_path.to_path_buf(),
        sample_rate: WHISPER_AUDIO_SAMPLE_RATE,
        channels: WHISPER_AUDIO_CHANNELS,
        sample_count,
        duration,
    })
}

fn drain_decoded_audio_frames(
    decoder: &mut ffmpeg::decoder::Audio,
    decoded: &mut FfAudioFrame,
    resampler: &mut Option<(Sample, ChannelLayout, u32, ResampleContext)>,
    writer: &mut BufWriter<File>,
    temp_wav_path: &Path,
    total_pcm_bytes: &mut u64,
    max_pcm_bytes: u64,
) -> Result<(), MediaError> {
    while decoder.receive_frame(decoded).is_ok() {
        let in_format = decoded.format();
        let in_rate = decoded.rate();
        if in_rate == 0 {
            return Err(MediaError::DecodeFailed {
                message: "decoded audio frame reported zero sample rate".to_string(),
            });
        }
        let in_layout = if decoded.channel_layout().is_empty() {
            let fallback = ChannelLayout::default(i32::from(decoded.channels().max(1)));
            decoded.set_channel_layout(fallback);
            fallback
        } else {
            decoded.channel_layout()
        };

        let needs_new = match resampler {
            Some((fmt, layout, rate, _)) => {
                *fmt != in_format || *layout != in_layout || *rate != in_rate
            }
            None => true,
        };
        if needs_new {
            let ctx = ResampleContext::get(
                in_format,
                in_layout,
                in_rate,
                Sample::I16(SampleType::Packed),
                ChannelLayout::MONO,
                WHISPER_AUDIO_SAMPLE_RATE,
            )
            .map_err(|err| MediaError::DecodeFailed {
                message: format!("failed to initialize audio resampler: {err}"),
            })?;
            *resampler = Some((in_format, in_layout, in_rate, ctx));
        }

        if let Some((_, _, _, ctx)) = resampler {
            let mut resampled = new_whisper_pcm16_frame();
            let _ = ctx
                .run(decoded, &mut resampled)
                .map_err(|err| MediaError::DecodeFailed {
                    message: format!("audio resample failed: {err}"),
                })?;
            if resampled.samples() > 0 {
                write_pcm16_frame(
                    &resampled,
                    writer,
                    temp_wav_path,
                    total_pcm_bytes,
                    max_pcm_bytes,
                )?;
            }
        }
    }
    Ok(())
}

fn new_whisper_pcm16_frame() -> FfAudioFrame {
    let mut frame = FfAudioFrame::empty();
    frame.set_format(Sample::I16(SampleType::Packed));
    frame.set_channel_layout(ChannelLayout::MONO);
    frame.set_rate(WHISPER_AUDIO_SAMPLE_RATE);
    frame
}

fn write_pcm16_frame(
    frame: &FfAudioFrame,
    writer: &mut BufWriter<File>,
    temp_wav_path: &Path,
    total_pcm_bytes: &mut u64,
    max_pcm_bytes: u64,
) -> Result<(), MediaError> {
    let sample_count = frame.samples();
    let byte_len = sample_count.checked_mul(2).ok_or(MediaError::DecodeFailed {
        message: "resampled audio byte length overflow".to_string(),
    })?;
    let next_total = total_pcm_bytes
        .checked_add(byte_len as u64)
        .ok_or(MediaError::AudioLimitExceeded {
            actual: u64::MAX,
            max: max_pcm_bytes,
        })?;
    if next_total > max_pcm_bytes {
        return Err(MediaError::AudioLimitExceeded {
            actual: next_total,
            max: max_pcm_bytes,
        });
    }
    let plane = frame.data(0);
    let Some(bytes) = plane.get(..byte_len) else {
        return Err(MediaError::DecodeFailed {
            message: "resampled audio plane shorter than expected sample count".to_string(),
        });
    };
    writer.write_all(bytes).map_err(|source| MediaError::Io {
        path: temp_wav_path.to_path_buf(),
        source,
    })?;
    *total_pcm_bytes = next_total;
    Ok(())
}

fn build_wav_header(
    sample_rate: u32,
    channels: u16,
    bits_per_sample: u16,
    data_size: u32,
) -> Vec<u8> {
    let block_align = channels.saturating_mul(bits_per_sample / 8);
    let byte_rate = sample_rate.saturating_mul(u32::from(block_align));
    let riff_chunk_size = 36u32.saturating_add(data_size);

    let mut hdr = Vec::with_capacity(WAV_HEADER_BYTES);
    hdr.extend_from_slice(b"RIFF");
    hdr.extend_from_slice(&riff_chunk_size.to_le_bytes());
    hdr.extend_from_slice(b"WAVE");
    hdr.extend_from_slice(b"fmt ");
    hdr.extend_from_slice(&16u32.to_le_bytes());
    hdr.extend_from_slice(&1u16.to_le_bytes()); // PCM format
    hdr.extend_from_slice(&channels.to_le_bytes());
    hdr.extend_from_slice(&sample_rate.to_le_bytes());
    hdr.extend_from_slice(&byte_rate.to_le_bytes());
    hdr.extend_from_slice(&block_align.to_le_bytes());
    hdr.extend_from_slice(&bits_per_sample.to_le_bytes());
    hdr.extend_from_slice(b"data");
    hdr.extend_from_slice(&data_size.to_le_bytes());
    hdr
}

fn create_unique_temp_wav_path(parent_dir: &Path) -> PathBuf {
    let pid = std::process::id();
    let seq = AUDIO_TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut rand_bytes = [0u8; 4];
    let _ = getrandom::fill(&mut rand_bytes);
    let suffix = u32::from_le_bytes(rand_bytes);
    parent_dir.join(format!(".zonda-audio-{pid}-{seq}-{suffix:08x}.wav.tmp"))
}

struct TempFileGuard {
    path: PathBuf,
    armed: bool,
}

impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
}
