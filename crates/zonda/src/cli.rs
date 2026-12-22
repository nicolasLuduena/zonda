use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};

/// Zonda local creative studio CLI.
#[derive(Debug, Parser)]
#[command(name = "zonda", version, about = "Zonda local creative studio CLI")]
pub struct Cli {
    /// Override runtime discovery directory (defaults to $XDG_RUNTIME_DIR/zonda or ~/.config/zonda).
    #[arg(long, global = true, env = "ZONDA_RUNTIME_DIR")]
    pub runtime_dir: Option<PathBuf>,

    /// Override config directory (defaults to $XDG_CONFIG_HOME/zonda or ~/.config/zonda).
    #[arg(long, global = true, env = "ZONDA_CONFIG_DIR")]
    pub config_dir: Option<PathBuf>,

    /// Override default projects root directory (defaults to ~/ZondaProjects).
    #[arg(long, global = true, env = "ZONDA_PROJECTS_DIR")]
    pub projects_dir: Option<PathBuf>,

    #[command(subcommand)]
    pub command: TopCommand,
}

#[derive(Debug, Subcommand)]
pub enum TopCommand {
    /// Create, open, and list local Zonda Projects.
    Project(ProjectArgs),

    /// Import an image, video, audio, or font asset non-destructively via Smart Media Import.
    Import(ImportArgs),

    /// Inspect missing Smart Media, relink moved sources, and consolidate external assets into `assets/`.
    Media(MediaArgs),

    /// Cut timed clips and captions directly from transcript word or silence spans.
    Transcript(TranscriptArgs),

    /// Render and export a Deliverable into `<project>/exports/`.
    Export(ExportArgs),

    /// Render a single frame of a static or timed Composition at exact `zonda-time` ticks to PNG.
    RenderFrame(RenderFrameArgs),

    /// Validate and apply atomic Transactions through `zonda-engine`.
    Tx(TxArgs),

    /// Deterministically undo the most recent committed Transaction.
    Undo(HistoryArgs),

    /// Deterministically redo the most recently undone Transaction.
    Redo(HistoryArgs),

    /// Create, list, and restore SQLite Time Travel Snapshots in `.zonda/history.db`.
    Snapshot(SnapshotArgs),

    /// Inspect or stop the local loopback `zondad` daemon.
    Daemon(DaemonArgs),
}

#[derive(Debug, Args)]
pub struct DaemonArgs {
    #[command(subcommand)]
    pub command: DaemonCommand,
}

#[derive(Debug, Subcommand)]
pub enum DaemonCommand {
    /// Probe the local `zondad` instance and print its PID, port, and protocol version.
    Status,

    /// Request a graceful shutdown of the running local `zondad` instance.
    Stop,
}

#[derive(Debug, Args)]
pub struct ImportArgs {
    /// Source media file path on disk (never mutated).
    pub source: PathBuf,

    /// Path to the target Zonda Project directory (defaults to current directory).
    #[arg(long, default_value = ".")]
    pub project: PathBuf,

    /// Smart Media identifier stored in `zonda.json` (defaults to a sanitized stem).
    #[arg(long)]
    pub id: Option<String>,

    /// Optional destination filename strictly inside `<project>/assets/`.
    #[arg(long)]
    pub name: Option<String>,

    /// Mark asset as AI-generated so it is always copied into `<project>/assets/` regardless of size.
    #[arg(long)]
    pub ai_generated: bool,
}

#[derive(Debug, Args)]
pub struct MediaArgs {
    #[command(subcommand)]
    pub command: MediaCommand,
}

#[derive(Debug, Subcommand)]
pub enum MediaCommand {
    /// Inspect Smart Media records and report structured MissingMedia diagnostics.
    Status(MediaStatusArgs),

    /// Relink missing Smart Media to a relocated file or search directory via an atomic Transaction.
    Relink(MediaRelinkArgs),

    /// Consolidate external path-referenced Smart Media into `<project>/assets/` (copy or OS reflink).
    Consolidate(MediaConsolidateArgs),
}

#[derive(Debug, Args)]
pub struct MediaStatusArgs {
    /// Path to the Zonda Project directory (defaults to current directory).
    #[arg(long, default_value = ".")]
    pub project: PathBuf,

    /// Output structured status and `MissingMedia` diagnostics as pretty-printed JSON.
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct MediaRelinkArgs {
    /// Path to the Zonda Project directory (defaults to current directory).
    #[arg(long, default_value = ".")]
    pub project: PathBuf,

    /// Target Smart Media ID to relink (required with --path; optional filter with --search-dir).
    #[arg(long)]
    pub id: Option<String>,

    /// Relocated source file path to relink `--id` to (mutually exclusive with --search-dir).
    #[arg(long, conflicts_with = "search_dir", required_unless_present = "search_dir")]
    pub path: Option<PathBuf>,

    /// Directory to scan for relocated missing media by SHA-256 checksum or filename.
    #[arg(long, conflicts_with = "path", required_unless_present = "path")]
    pub search_dir: Option<PathBuf>,

    /// Require the relinked candidate's SHA-256 checksum to match the recorded checksum.
    #[arg(long)]
    pub require_checksum: bool,

    /// Output structured relink result and committed `DocumentDiff` as pretty-printed JSON.
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct MediaConsolidateArgs {
    /// Path to the Zonda Project directory (defaults to current directory).
    #[arg(long, default_value = ".")]
    pub project: PathBuf,

    /// Optional Smart Media IDs to consolidate (repeatable; defaults to all PathReference assets).
    #[arg(long = "id")]
    pub ids: Vec<String>,

    /// Output structured consolidate report and committed `DocumentDiff` as pretty-printed JSON.
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct TranscriptArgs {
    #[command(subcommand)]
    pub command: TranscriptCommand,
}

#[derive(Debug, Subcommand)]
pub enum TranscriptCommand {
    /// Compile transcript word or silence spans into one atomic, undoable timeline Transaction.
    Cut(TranscriptCutArgs),
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliTranscriptCutMode {
    DeleteSpans,
    KeepSpans,
}

#[derive(Debug, Args)]
pub struct TranscriptCutArgs {
    /// Path to the Zonda Project directory (defaults to current directory).
    #[arg(long, default_value = ".")]
    pub project: PathBuf,

    /// Target timed Composition ID.
    #[arg(long)]
    pub composition: String,

    /// Target registered TranscriptAsset ID.
    #[arg(long)]
    pub transcript: String,

    /// Cut mode: `delete-spans` (remove selected spans) or `keep-spans` (keep highlight spans).
    #[arg(long, value_enum, default_value_t = CliTranscriptCutMode::DeleteSpans)]
    pub mode: CliTranscriptCutMode,

    /// Inclusive 0-based word index or span (`IDX`, `START..=END`, or `START-END`; repeatable).
    #[arg(long = "words")]
    pub words: Vec<String>,

    /// Explicit silence gap target (`leading` for pre-word-0 silence, or 0-based `after_word_index`; repeatable).
    #[arg(long = "silence")]
    pub silences: Vec<String>,

    /// Remove all silence gaps with duration >= exact milliseconds (`Ticks::from_millis`).
    #[arg(long = "silences-over-ms", conflicts_with = "silences_over_ticks")]
    pub silences_over_ms: Option<i64>,

    /// Remove all silence gaps with duration >= exact `zonda-time` ticks.
    #[arg(long = "silences-over-ticks", conflicts_with = "silences_over_ms")]
    pub silences_over_ticks: Option<i64>,

    /// Optional non-negative timeline offset in exact `zonda-time` ticks.
    #[arg(long = "timeline-offset-ticks", allow_hyphen_values = true)]
    pub timeline_offset_ticks: Option<i64>,

    /// Optional human-readable Transaction label.
    #[arg(long)]
    pub label: Option<String>,

    /// Output structured `TranscriptCutResponse` and `DocumentDiff` as pretty-printed JSON.
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct RenderFrameArgs {
    /// Exact evaluation timestamp in `zonda-time` ticks (`0` = start / static fast path).
    #[arg(long = "t", allow_hyphen_values = true)]
    pub t: i64,

    /// Path to the Zonda Project directory (defaults to current directory).
    #[arg(long, default_value = ".")]
    pub project: PathBuf,

    /// Composition ID to evaluate (optional when --deliverable is set or Project defines one Composition).
    #[arg(long)]
    pub composition: Option<String>,

    /// Deliverable ID to evaluate (optional; applies Deliverable output dimensions).
    #[arg(long)]
    pub deliverable: Option<String>,

    /// Relative output PNG filename strictly inside `<project>/exports/` (defaults to `frame-<t>.png`).
    #[arg(long)]
    pub out: Option<String>,
}

#[derive(Debug, Args)]
pub struct ExportArgs {
    /// Export the evaluated static Composition as PNG file(s).
    #[arg(long)]
    pub png: bool,

    /// Export the evaluated static Composition as JPG file(s).
    #[arg(long)]
    pub jpg: bool,

    /// Export the evaluated static Composition as WebP file(s).
    #[arg(long)]
    pub webp: bool,

    /// Export the evaluated static Composition as a single (multi-page) PDF file.
    #[arg(long)]
    pub pdf: bool,

    /// Export the evaluated timed Composition as a playable H.264 (+ AAC audio) MP4 file.
    #[arg(long)]
    pub mp4: bool,

    /// Path to the Zonda Project directory (defaults to current directory).
    #[arg(long, default_value = ".")]
    pub project: PathBuf,

    /// Deliverable ID to export (optional when the Project defines exactly one Deliverable).
    #[arg(long)]
    pub deliverable: Option<String>,

    /// Composition ID to export directly (optional when --deliverable is not set).
    #[arg(long)]
    pub composition: Option<String>,

    /// Relative output filename or prefix strictly inside `<project>/exports/` (or `--out-dir`).
    #[arg(long)]
    pub out: Option<String>,

    /// Optional explicit validated output directory (defaults to `<project>/exports/`).
    #[arg(long)]
    pub out_dir: Option<PathBuf>,

    /// Output structured export summary and final `ExportJobProgress` as pretty-printed JSON.
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct TxArgs {
    #[command(subcommand)]
    pub command: TxCommand,
}

#[derive(Debug, Subcommand)]
pub enum TxCommand {
    /// Apply a JSON-encoded atomic Transaction to a Project.
    Apply(TxApplyArgs),
}

#[derive(Debug, Args)]
pub struct TxApplyArgs {
    /// Path to the Zonda Project directory (defaults to current directory).
    #[arg(long, default_value = ".")]
    pub project: PathBuf,

    /// Path to a UTF-8 JSON file containing a `zonda-proto` Transaction.
    #[arg(long, conflicts_with = "inline", required_unless_present = "inline")]
    pub file: Option<PathBuf>,

    /// Inline UTF-8 JSON string containing a `zonda-proto` Transaction.
    #[arg(long, conflicts_with = "file", required_unless_present = "file")]
    pub inline: Option<String>,

    /// Output the committed `DocumentDiff` as pretty-printed JSON.
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct HistoryArgs {
    /// Path to the Zonda Project directory (defaults to current directory).
    #[arg(long, default_value = ".")]
    pub project: PathBuf,

    /// Output the resulting `DocumentDiff` as pretty-printed JSON.
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct SnapshotArgs {
    #[command(subcommand)]
    pub command: SnapshotCommand,
}

#[derive(Debug, Subcommand)]
pub enum SnapshotCommand {
    /// Create a named or auto-labeled Time Travel Snapshot in `.zonda/history.db`.
    Create(SnapshotCreateArgs),

    /// List persisted Time Travel Snapshots in `.zonda/history.db`.
    Ls(SnapshotLsArgs),

    /// Restore a Time Travel Snapshot as a single atomic, undoable Transaction.
    Restore(SnapshotRestoreArgs),
}

#[derive(Debug, Args)]
pub struct SnapshotCreateArgs {
    /// Human-readable checkpoint label (required unless --auto is passed).
    #[arg(required_unless_present = "auto")]
    pub label: Option<String>,

    /// Create an auto-labeled snapshot (optional custom label may still be provided).
    #[arg(long)]
    pub auto: bool,

    /// Path to the Zonda Project directory (defaults to current directory).
    #[arg(long, default_value = ".")]
    pub project: PathBuf,

    /// Output the created `SnapshotMetadata` as pretty-printed JSON.
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct SnapshotLsArgs {
    /// Path to the Zonda Project directory (defaults to current directory).
    #[arg(long, default_value = ".")]
    pub project: PathBuf,

    /// Output snapshot metadata list as pretty-printed JSON.
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct SnapshotRestoreArgs {
    /// Snapshot identifier to restore (from `zonda snapshot ls`).
    pub id: String,

    /// Path to the Zonda Project directory (defaults to current directory).
    #[arg(long, default_value = ".")]
    pub project: PathBuf,

    /// Output the resulting `DocumentDiff` as pretty-printed JSON.
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
pub struct ProjectArgs {
    #[command(subcommand)]
    pub command: ProjectCommand,
}

#[derive(Debug, Subcommand)]
pub enum ProjectCommand {
    /// Create a new Zonda Project folder (`zonda.json` + `.zonda/`) and register it.
    New {
        /// Human-readable project name (also used as the folder name unless --dir is passed).
        name: String,

        /// Create the project at an explicit local folder instead of under ~/ZondaProjects/<name>.
        #[arg(long)]
        dir: Option<PathBuf>,
    },

    /// Validate and register an existing local Zonda Project folder.
    Open {
        /// Path to an existing Zonda Project directory containing `zonda.json`.
        path: PathBuf,

        /// Output opened Project info and any `MissingMedia` diagnostics as pretty-printed JSON.
        #[arg(long)]
        json: bool,
    },

    /// List recently opened Zonda Projects from the Hybrid Project registry.
    Ls {
        /// Output registry entries as pretty-printed JSON.
        #[arg(long)]
        json: bool,
    },
}
