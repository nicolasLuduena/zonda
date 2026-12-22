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
mod display;
mod encode;
mod error;
mod handoff;
mod import;
mod relink;

pub use audio::{
    AudioExtractReport, AudioProbe, MAX_AUDIO_MIX_SAMPLES, MAX_EXTRACTED_AUDIO_BYTES, PcmMixClip,
    StereoPcmBuffer, TARGET_AUDIO_CHANNELS, TARGET_AUDIO_SAMPLE_RATE, WHISPER_AUDIO_CHANNELS,
    WHISPER_AUDIO_SAMPLE_RATE, decode_audio_pcm_48k_stereo, decode_audio_pcm_range_48k_stereo,
    extract_audio_to_wav,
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
pub use import::{ImportOptions, ImportedFile, import_media_file, smart_media_import};
pub use relink::{
    ConsolidateEntry, ConsolidateReport, MAX_BULK_MEDIA_BATCH, MAX_RELINK_SEARCH_DEPTH,
    MAX_RELINK_SEARCH_ENTRIES, RelinkMatchKind, RelinkOptions, RelinkOutcome,
    consolidate_project_media, find_relink_candidate, relink_missing_media_from_dir,
    relink_smart_media,
};
