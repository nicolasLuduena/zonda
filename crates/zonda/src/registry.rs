use std::path::PathBuf;

use zonda_doc::DocError;
use zonda_engine::EngineError;
use zonda_media::MediaError;
use zonda_proto::ProtoError;
use zonda_render::RenderError;
use zonda_time::TimeError;
use zondad::DaemonError;

pub use zondad::RegistryEntry;

/// Structured errors for the `zonda` CLI client.
#[derive(Debug, thiserror::Error)]
pub enum CliError {
    #[error(transparent)]
    Doc(#[from] DocError),

    #[error(transparent)]
    Proto(#[from] ProtoError),

    #[error(transparent)]
    Engine(#[from] EngineError),

    #[error(transparent)]
    Render(#[from] RenderError),

    #[error(transparent)]
    Daemon(#[from] DaemonError),

    #[error(transparent)]
    Media(#[from] MediaError),

    #[error(transparent)]
    Time(#[from] TimeError),

    #[error("missing transaction input; pass --file <path> or --inline <json>")]
    MissingTransactionInput,

    #[error("missing snapshot label; pass <label> or --auto")]
    MissingSnapshotLabel,

    #[error("failed to serialize snapshot JSON: {source}")]
    MalformedSnapshotJson { source: serde_json::Error },

    #[error("failed to serialize export JSON: {source}")]
    MalformedExportJson { source: serde_json::Error },

    #[error("failed to serialize media JSON: {source}")]
    MalformedMediaJson { source: serde_json::Error },

    #[error("invalid transcript cut argument `{arg}`: {reason}")]
    InvalidTranscriptCutArg { arg: String, reason: &'static str },

    #[error("missing export format flag; pass one of --png, --jpg, --webp, --pdf, or --mp4")]
    MissingExportFormat,

    #[error(
        "multiple export format flags specified; pass exactly one of --png, --jpg, --webp, --pdf, or --mp4"
    )]
    MultipleExportFormats,

    #[error("project defines no deliverables to export")]
    NoDeliverables,

    #[error("project defines {count} deliverables; pass --deliverable <id>")]
    AmbiguousDeliverable { count: usize },

    #[error("project defines no compositions to render")]
    NoCompositions,

    #[error("project defines {count} compositions; pass --composition <id> or --deliverable <id>")]
    AmbiguousComposition { count: usize },

    #[error("cannot specify both --composition and --deliverable")]
    ConflictingRenderTarget,

    #[error("smart media id `{id}` already exists in zonda.json")]
    DuplicateMediaId { id: String },

    #[error("malformed registry JSON: {source}")]
    MalformedRegistryJson { source: serde_json::Error },

    #[error("expected a regular file at {}", path.display())]
    NotAFile { path: PathBuf },

    #[error("I/O error at {}: {source}", path.display())]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
}
