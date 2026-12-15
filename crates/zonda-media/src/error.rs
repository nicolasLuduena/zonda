use std::path::PathBuf;

use zonda_doc::DocError;
use zonda_time::{Ticks, TimeError};

/// Structured errors returned by `zonda-media` import, probing, and async FFmpeg decoding.
#[derive(Debug, thiserror::Error)]
pub enum MediaError {
    #[error(transparent)]
    Doc(#[from] DocError),

    #[error(transparent)]
    Time(#[from] TimeError),

    #[error("failed to initialize FFmpeg runtime: {message}")]
    FfmpegInit { message: String },

    #[error("failed to open media file {}: {message}", path.display())]
    OpenFailed { path: PathBuf, message: String },

    #[error("no video stream found in {}", path.display())]
    NoVideoStream { path: PathBuf },

    #[error("no audio stream found in {}", path.display())]
    NoAudioStream { path: PathBuf },

    #[error("extracted audio exceeds maximum byte limit ({actual} bytes > {max} bytes)")]
    AudioLimitExceeded { actual: u64, max: u64 },

    #[error("video decode failed: {message}")]
    DecodeFailed { message: String },

    #[error("video encode failed: {message}")]
    EncodeFailed { message: String },

    #[error("video export was cancelled")]
    ExportCancelled,

    #[error("video seek to {} failed: {message}", target.as_i64())]
    SeekFailed { target: Ticks, message: String },

    #[error("invalid video dimensions {width}x{height}")]
    InvalidDimensions { width: u32, height: u32 },

    #[error("unsupported media format at {}: {reason}", path.display())]
    UnsupportedFormat { path: PathBuf, reason: &'static str },

    #[error("I/O error at {}: {source}", path.display())]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
}
