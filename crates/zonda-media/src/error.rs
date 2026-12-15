use std::path::PathBuf;

use zonda_doc::{DocError, MediaKind};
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

    #[error("smart media `{media_id}` was not found in project")]
    MediaNotFound { media_id: String },

    #[error(
        "relink candidate for `{media_id}` has media kind {found:?}, expected {expected:?}"
    )]
    KindMismatch {
        media_id: String,
        expected: MediaKind,
        found: MediaKind,
    },

    #[error(
        "checksum mismatch for smart media `{media_id}`: expected {expected}, got {actual}"
    )]
    ChecksumMismatch {
        media_id: String,
        expected: String,
        actual: String,
    },

    #[error(
        "cannot consolidate missing smart media `{media_id}` (expected source at {expected_path})"
    )]
    MissingSource {
        media_id: String,
        expected_path: String,
    },

    #[error(
        "no matching relink candidate found for `{media_id}` in {}",
        search_dir.display()
    )]
    RelinkCandidateNotFound {
        media_id: String,
        search_dir: PathBuf,
    },

    #[error("bulk media operation exceeds maximum batch limit ({actual} > {max})")]
    BatchLimitExceeded { actual: usize, max: usize },

    #[error("I/O error at {}: {source}", path.display())]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
}
