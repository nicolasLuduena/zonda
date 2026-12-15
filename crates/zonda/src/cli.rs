use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

/// Zonda local creative studio CLI.
#[derive(Debug, Parser)]
#[command(name = "zonda", version, about = "Zonda local creative studio CLI")]
pub struct Cli {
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

    /// Import a small image asset (<= 25 MiB) non-destructively into `<project>/assets/`.
    Import(ImportArgs),

    /// Render and export a Deliverable into `<project>/exports/`.
    Export(ExportArgs),
}

#[derive(Debug, Args)]
pub struct ImportArgs {
    /// Source image file path on disk (never mutated).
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

    /// Path to the Zonda Project directory (defaults to current directory).
    #[arg(long, default_value = ".")]
    pub project: PathBuf,

    /// Deliverable ID to export (optional when the Project defines exactly one Deliverable).
    #[arg(long)]
    pub deliverable: Option<String>,

    /// Relative output filename or prefix strictly inside `<project>/exports/` (or `--out-dir`).
    #[arg(long)]
    pub out: Option<String>,

    /// Optional explicit validated output directory (defaults to `<project>/exports/`).
    #[arg(long)]
    pub out_dir: Option<PathBuf>,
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
    },

    /// List recently opened Zonda Projects from the Hybrid Project registry.
    Ls {
        /// Output registry entries as pretty-printed JSON.
        #[arg(long)]
        json: bool,
    },
}
