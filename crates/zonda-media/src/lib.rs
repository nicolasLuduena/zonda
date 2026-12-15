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
mod decode;
mod encode;
mod error;
mod handoff;
mod import;

pub use audio::{
    AudioExtractReport, MAX_EXTRACTED_AUDIO_BYTES, WHISPER_AUDIO_CHANNELS,
    WHISPER_AUDIO_SAMPLE_RATE, extract_audio_to_wav, extract_audio_to_wav_with_limit,
};
pub use decode::{
    AsyncVideoDecoder, VideoDecoderSession, VideoProbe, WakeupCallback, decode_frame_at,
    probe_video,
};
pub use encode::{
    ExportJobProgress, ExportJobState, MAX_MP4_EXPORT_FRAMES, Mp4EncodeConfig, Mp4EncodeReport,
    ProgressCallback, VideoFrameEncoder, open_h264_mp4_encoder_in_dir,
    open_project_h264_mp4_encoder,
};
pub use error::MediaError;
pub use handoff::{ColorRange, ColorSpace, FrameHandoff, HandoffStats, VideoFrame};
pub use import::{ImportOptions, smart_media_import};
