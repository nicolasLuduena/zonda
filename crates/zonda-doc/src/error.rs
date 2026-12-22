use std::path::PathBuf;

use zonda_time::Ticks;

use crate::source_bounds::ClipSourceKind;
use crate::variables::{LayerProperty, VariableType};

/// Structured errors returned by `zonda-doc` persistence, validation, and path guards.
// TRUSTED: thiserror's `#[from]` on TimeError generates `impl From<TimeError> for DocError`, which wraps the error unchanged with no logic of its own; acceptance tests cover the error surface.
#[derive(Debug, thiserror::Error)]
pub enum DocError {
    #[error("invalid project name `{name}`: {reason}")]
    InvalidProjectName { name: String, reason: &'static str },

    #[error("invalid project field `{field}`: {reason}")]
    InvalidField {
        field: &'static str,
        reason: &'static str,
    },

    #[error("path traversal or symlink escape rejected: {}", path.display())]
    PathTraversal { path: PathBuf },

    #[error("expected a directory at {}", path.display())]
    NotADirectory { path: PathBuf },

    #[error("project already exists at {}", path.display())]
    ProjectAlreadyExists { path: PathBuf },

    #[error("missing project file at {}", path.display())]
    MissingProjectFile { path: PathBuf },

    #[error("file exceeds maximum allowed size ({actual} bytes > {max} bytes)")]
    FileTooLarge { actual: u64, max: usize },

    #[error("asset exceeds maximum allowed copy-import size ({actual} bytes > {max} bytes)")]
    AssetTooLarge { actual: u64, max: u64 },

    #[error("text layer exceeds maximum allowed length ({actual} bytes > {max} bytes)")]
    TextTooLong { actual: usize, max: usize },

    #[error("invalid or unsupported image at {}: {reason}", path.display())]
    InvalidImage { path: PathBuf, reason: &'static str },

    #[error("`{name}` changed while it was copied; try again")]
    SourceChanged { name: String },

    #[error("invalid or unsupported font: {reason}")]
    InvalidFont { reason: &'static str },

    #[error("missing {kind} reference `{id}`")]
    MissingReference { kind: &'static str, id: String },

    #[error(
        "clip `{clip_id}` reads past the end of {source_kind} `{source_id}`, which is {} long",
        display_length(*source_duration)
    )]
    ClipPastSourceEnd {
        clip_id: String,
        source_kind: ClipSourceKind,
        source_id: String,
        source_duration: Ticks,
    },

    /// A Project on disk that has a [`DocError::ClipPastSourceEnd`].
    #[error(
        "{source}. To open the Project, shorten or remove this clip in {}",
        path.display()
    )]
    UnusableProjectFile {
        path: PathBuf,
        source: Box<DocError>,
    },

    #[error("variable `{variable_id}` has type `{actual}` (expected `{expected}`)")]
    VariableTypeMismatch {
        variable_id: String,
        expected: VariableType,
        actual: VariableType,
    },

    #[error("cannot bind property `{property}` on layer `{layer_id}`: {reason}")]
    UnsupportedBindingTarget {
        layer_id: String,
        property: LayerProperty,
        reason: &'static str,
    },

    #[error("string variable exceeds maximum allowed length ({actual} bytes > {max} bytes)")]
    VariableStringTooLong { actual: usize, max: usize },

    #[error("JSON nesting depth exceeds maximum allowed depth of {max_depth}")]
    NestingTooDeep { max_depth: usize },

    #[error("unsupported zonda.json schema_version {found} (expected {expected})")]
    UnsupportedSchemaVersion { found: u32, expected: u32 },

    #[error("invalid UTF-8 in project document: {source}")]
    InvalidUtf8 { source: std::str::Utf8Error },

    #[error("malformed zonda.json: {source}")]
    MalformedJson { source: serde_json::Error },

    #[error(transparent)]
    Time(#[from] zonda_time::TimeError),

    #[error("I/O error at {}: {source}", path.display())]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
}

/// Milliseconds are not enough for the shortest sources: a clip error would call them 0.000 s long.
fn display_length(length: Ticks) -> String {
    let seconds = length.to_seconds_f64();
    if seconds == 0.0 || seconds >= 0.001 {
        format!("{seconds:.3} s")
    } else {
        format!("{:.3} µs", seconds * 1e6)
    }
}
