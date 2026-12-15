#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )
)]

mod audio;
mod audio_extract;
mod decode;
mod encode;
mod error;
mod handoff;
mod import;

pub use audio::{
    AudioExtractReport, AudioProbe, MAX_AUDIO_MIX_SAMPLES, MAX_EXTRACTED_AUDIO_BYTES, PcmMixClip,
    StereoPcmBuffer, TARGET_AUDIO_CHANNELS, TARGET_AUDIO_SAMPLE_RATE, WHISPER_AUDIO_CHANNELS,
    WHISPER_AUDIO_SAMPLE_RATE, decode_audio_pcm_48k_stereo, extract_audio_to_wav,
    extract_audio_to_wav_with_limit, mix_audio_plan, mix_pcm_clips, probe_audio, sample_to_ticks,
    ticks_to_sample_ceil, ticks_to_sample_floor,
};
pub use decode::{
    AsyncVideoDecoder, VideoDecoderSession, VideoProbe, WakeupCallback, decode_frame_at,
    probe_video,
};
pub use encode::{
    AudioEncodeConfig, ExportJobProgress, ExportJobState, MAX_MP4_EXPORT_FRAMES, Mp4EncodeConfig,
    Mp4EncodeReport, ProgressCallback, VideoFrameEncoder, open_h264_mp4_encoder_in_dir,
    open_project_h264_mp4_encoder,
};
pub use error::MediaError;
pub use handoff::{ColorRange, ColorSpace, FrameHandoff, HandoffStats, VideoFrame};
pub use import::{ImportOptions, smart_media_import};
