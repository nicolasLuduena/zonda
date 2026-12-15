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
