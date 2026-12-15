#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )
)]

mod cli;
mod registry;
mod time;

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use zonda_doc::{init_project_in_dir, init_project_in_root, load_project_dir};

use crate::cli::{Cli, ProjectArgs, ProjectCommand, TopCommand};
use crate::registry::{CliError, ProjectRegistry, RegistryEntry};
use crate::time::now_rfc3339;

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<(), CliError> {
    let Cli {
        config_dir,
        projects_dir,
        command,
    } = cli;

    let resolved_config_dir = resolve_config_dir(config_dir)?;

    match command {
        TopCommand::Project(ProjectArgs { command }) => match command {
            ProjectCommand::New { name, dir } => {
                let now = now_rfc3339();
                let (canonical_dir, project) = match dir {
                    Some(target_dir) => init_project_in_dir(&target_dir, &name, &now)?,
                    None => {
                        let resolved_projects_dir = resolve_projects_dir(projects_dir)?;
                        init_project_in_root(&resolved_projects_dir, &name, &now)?
                    }
                };

                let mut reg = ProjectRegistry::load(&resolved_config_dir)?;
                reg.record_opened(&canonical_dir, &project.title, &now);
                let _ = reg.save(&resolved_config_dir)?;

                println!(
                    "Created project `{}` at {}",
                    project.title,
                    canonical_dir.display()
                );
                Ok(())
            }
            ProjectCommand::Open { path } => {
                let (canonical_dir, project) = load_project_dir(&path)?;
                let now = now_rfc3339();

                let mut reg = ProjectRegistry::load(&resolved_config_dir)?;
                reg.record_opened(&canonical_dir, &project.title, &now);
                let _ = reg.save(&resolved_config_dir)?;

                println!(
                    "Opened project `{}` at {}",
                    project.title,
                    canonical_dir.display()
                );
                Ok(())
            }
            ProjectCommand::Ls { json } => {
                let reg = ProjectRegistry::load(&resolved_config_dir)?;
                if json {
                    let rendered = serde_json::to_string_pretty(&reg)
                        .map_err(|source| CliError::MalformedRegistryJson { source })?;
                    println!("{rendered}");
                } else if reg.projects.is_empty() {
                    println!("No recent projects.");
                } else {
                    for RegistryEntry {
                        path,
                        title,
                        last_opened,
                    } in &reg.projects
                    {
                        println!("{title}\t{path}\t{last_opened}");
                    }
                }
                Ok(())
            }
        },
    }
}

fn resolve_config_dir(override_dir: Option<PathBuf>) -> Result<PathBuf, CliError> {
    if let Some(dir) = override_dir {
        return Ok(dir);
    }

    if let Some(xdg) = env::var_os("XDG_CONFIG_HOME")
        && !xdg.is_empty()
    {
        return Ok(PathBuf::from(xdg).join("zonda"));
    }

    Ok(home_dir()?.join(".config").join("zonda"))
}

fn resolve_projects_dir(override_dir: Option<PathBuf>) -> Result<PathBuf, CliError> {
    if let Some(dir) = override_dir {
        return Ok(dir);
    }

    Ok(home_dir()?.join("ZondaProjects"))
}

fn home_dir() -> Result<PathBuf, CliError> {
    if let Some(home) = env::var_os("HOME")
        && !home.is_empty()
    {
        return Ok(PathBuf::from(home));
    }

    if let Some(profile) = env::var_os("USERPROFILE")
        && !profile.is_empty()
    {
        return Ok(PathBuf::from(profile));
    }

    Err(CliError::MissingHomeDir)
}
