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
use zonda_doc::{
    eval_deliverable, import_image_copy, init_project_in_dir, init_project_in_root,
    load_project_dir, resolve_project_export_path, save_project_dir,
};
use zonda_render::{OffscreenGpu, SceneRenderer};

use crate::cli::{Cli, ExportArgs, ImportArgs, ProjectArgs, ProjectCommand, TopCommand};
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

    match command {
        TopCommand::Project(ProjectArgs { command }) => {
            let resolved_config_dir = resolve_config_dir(config_dir)?;
            match command {
                ProjectCommand::New { name, dir } => {
                    let mut reg = ProjectRegistry::load(&resolved_config_dir)?;
                    let now = now_rfc3339();
                    let (canonical_dir, project) = match dir {
                        Some(target_dir) => init_project_in_dir(&target_dir, &name, &now)?,
                        None => {
                            let resolved_projects_dir = resolve_projects_dir(projects_dir)?;
                            init_project_in_root(&resolved_projects_dir, &name, &now)?
                        }
                    };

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
                    let mut reg = ProjectRegistry::load(&resolved_config_dir)?;
                    let (canonical_dir, project) = load_project_dir(&path)?;
                    let now = now_rfc3339();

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
            }
        }
        TopCommand::Import(ImportArgs {
            source,
            project,
            id,
            name,
        }) => {
            let (canonical_dir, mut doc) = load_project_dir(&project)?;
            let media_id = match id {
                Some(explicit) => explicit,
                None => derive_media_id(&source, &doc.media),
            };
            if doc.media.contains_key(&media_id) {
                return Err(CliError::DuplicateMediaId { id: media_id });
            }

            let media = import_image_copy(&canonical_dir, &source, &media_id, name.as_deref())?;
            let asset_path = media.asset_path.clone();
            let (width, height) = (media.width, media.height);
            doc.media.insert(media.id.clone(), media);
            doc.updated_at = now_rfc3339();
            let _ = save_project_dir(&canonical_dir, &doc)?;

            println!("Imported media `{media_id}` -> {asset_path} ({width}x{height})");
            Ok(())
        }
        TopCommand::Export(ExportArgs {
            png,
            project,
            deliverable,
            out,
        }) => {
            if !png {
                return Err(CliError::MissingExportFormat);
            }

            let (canonical_dir, doc) = load_project_dir(&project)?;
            let deliverable_id = match deliverable {
                Some(explicit) => explicit,
                None => match doc.deliverables.len() {
                    0 => return Err(CliError::NoDeliverables),
                    1 => doc
                        .deliverables
                        .keys()
                        .next()
                        .cloned()
                        .ok_or(CliError::NoDeliverables)?,
                    count => return Err(CliError::AmbiguousDeliverable { count }),
                },
            };

            let scene = eval_deliverable(&doc, &deliverable_id)?;
            let rel_out = out.unwrap_or_else(|| format!("{deliverable_id}.png"));
            let output_path = resolve_project_export_path(&canonical_dir, &rel_out)?;

            let gpu = OffscreenGpu::new()?;
            let mut renderer = SceneRenderer::new();
            let rendered =
                gpu.export_scene_png(&mut renderer, &canonical_dir, &scene, &output_path)?;

            println!(
                "Exported deliverable `{deliverable_id}` to {} ({}x{})",
                output_path.display(),
                rendered.width,
                rendered.height
            );
            Ok(())
        }
    }
}

fn derive_media_id(
    source: &std::path::Path,
    existing: &std::collections::BTreeMap<String, zonda_doc::SmartMedia>,
) -> String {
    let raw_stem = source
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("asset");
    let sanitized: String = raw_stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let base = if sanitized.trim_matches('-').is_empty() {
        "media-asset".to_string()
    } else {
        format!("media-{}", sanitized.trim_matches('-'))
    };

    if !existing.contains_key(&base) {
        return base;
    }
    let mut suffix: u32 = 2;
    loop {
        let candidate = format!("{base}-{suffix}");
        if !existing.contains_key(&candidate) {
            return candidate;
        }
        suffix = suffix.saturating_add(1);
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
