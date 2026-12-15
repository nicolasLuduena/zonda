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
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Parser;
use zonda_doc::{
    DocError, EvaluatedLayer, ExportFormat, ParseLimits, eval, eval_deliverable_at,
    eval_deliverable_pages, format_export_page_rel_path, load_project_dir, read_bounded_file,
    resolve_export_path_in_dir, resolve_project_export_path, resolve_smart_media_path,
    save_project_dir, validate_no_traversal,
};
use zonda_engine::{ProjectEngine, SnapshotMetadata};
use zonda_media::{
    ColorRange, ColorSpace, ImportOptions, decode_frame_at, smart_media_import,
};
use zonda_proto::{DEFAULT_MAX_PROTO_JSON_BYTES, DEFAULT_MAX_PROTO_JSON_DEPTH, Transaction};
use zonda_render::{
    OffscreenGpu, SceneRenderer, Yuv420pPlaneData, YuvColorRange, YuvColorSpace,
    yuv_layer_cache_key,
};
use zonda_time::Ticks;
use zondad::{
    DaemonClient, resolve_config_dir, resolve_projects_dir, resolve_runtime_dir,
};

use crate::cli::{
    Cli, DaemonArgs, DaemonCommand, ExportArgs, HistoryArgs, ImportArgs, ProjectArgs,
    ProjectCommand, RenderFrameArgs, SnapshotArgs, SnapshotCommand, SnapshotCreateArgs,
    SnapshotLsArgs, SnapshotRestoreArgs, TopCommand, TxApplyArgs, TxArgs, TxCommand,
};
use crate::registry::{CliError, RegistryEntry};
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
        runtime_dir,
        config_dir,
        projects_dir,
        command,
    } = cli;

    match command {
        TopCommand::Project(ProjectArgs { command }) => {
            let resolved_config_dir = absolutize_validated(resolve_config_dir(config_dir)?)?;
            let resolved_runtime_dir = absolutize_validated(resolve_runtime_dir(
                runtime_dir,
                Some(resolved_config_dir.clone()),
            )?)?;

            match command {
                ProjectCommand::New { name, dir } => {
                    let abs_dir = match dir {
                        Some(target) => Some(absolutize_validated(target)?),
                        None => None,
                    };
                    let abs_projects_dir = if abs_dir.is_none() {
                        Some(absolutize_validated(resolve_projects_dir(projects_dir)?)?)
                    } else {
                        None
                    };

                    let resp = block_on_daemon(async {
                        let client = DaemonClient::connect_or_spawn(
                            &resolved_runtime_dir,
                            Some(&resolved_config_dir),
                            abs_projects_dir.as_deref(),
                        )
                        .await?;
                        client
                            .new_project(
                                &name,
                                abs_dir.as_deref(),
                                Some(&resolved_config_dir),
                                abs_projects_dir.as_deref(),
                            )
                            .await
                    })?;

                    println!("Created project `{}` at {}", resp.title, resp.project_dir);
                    Ok(())
                }
                ProjectCommand::Open { path } => {
                    let abs_path = absolutize_validated(path)?;
                    let resp = block_on_daemon(async {
                        let client = DaemonClient::connect_or_spawn(
                            &resolved_runtime_dir,
                            Some(&resolved_config_dir),
                            None,
                        )
                        .await?;
                        client
                            .open_project(&abs_path, Some(&resolved_config_dir))
                            .await
                    })?;

                    println!("Opened project `{}` at {}", resp.title, resp.project_dir);
                    Ok(())
                }
                ProjectCommand::Ls { json } => {
                    let reg = block_on_daemon(async {
                        let client = DaemonClient::connect_or_spawn(
                            &resolved_runtime_dir,
                            Some(&resolved_config_dir),
                            None,
                        )
                        .await?;
                        client.list_projects(Some(&resolved_config_dir)).await
                    })?;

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
            ai_generated,
        }) => {
            let (canonical_dir, mut doc) = load_project_dir(&project)?;
            let media_id = match id {
                Some(explicit) => explicit,
                None => derive_media_id(&source, &doc.media),
            };
            if doc.media.contains_key(&media_id) {
                return Err(CliError::DuplicateMediaId { id: media_id });
            }

            let media = smart_media_import(
                &canonical_dir,
                &source,
                &media_id,
                ImportOptions {
                    asset_file_name: name,
                    is_ai_generated: ai_generated,
                },
            )?;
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
            jpg,
            webp,
            pdf,
            project,
            deliverable,
            out,
            out_dir,
        }) => {
            let format = select_export_format(png, jpg, webp, pdf)?;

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

            let scenes = eval_deliverable_pages(&doc, &deliverable_id)?;
            let page_count = scenes.len();
            let base_rel_out = match out {
                Some(explicit) => explicit,
                None => {
                    if format == ExportFormat::Pdf || page_count == 1 {
                        format!("{deliverable_id}.{}", format.extension())
                    } else {
                        deliverable_id.clone()
                    }
                }
            };

            // Pre-validate every output path strictly before initializing GPU or creating dirs.
            let planned_count = if format == ExportFormat::Pdf {
                1
            } else {
                page_count
            };
            for idx in 0..planned_count {
                let rel = format_export_page_rel_path(&base_rel_out, format, idx, page_count)?;
                match out_dir.as_deref() {
                    Some(dir) => {
                        let _ = resolve_export_path_in_dir(dir, &rel)?;
                    }
                    None => {
                        let _ = resolve_project_export_path(&canonical_dir, &rel)?;
                    }
                }
            }

            let gpu = OffscreenGpu::new()?;
            let mut renderer = SceneRenderer::new();
            let report = match out_dir.as_deref() {
                Some(dir) => gpu.export_scenes_to_dir(
                    &mut renderer,
                    &canonical_dir,
                    dir,
                    &scenes,
                    format,
                    &base_rel_out,
                )?,
                None => gpu.export_scenes(
                    &mut renderer,
                    &canonical_dir,
                    &scenes,
                    format,
                    &base_rel_out,
                )?,
            };

            if report.output_paths.len() == 1
                && let Some(only_path) = report.output_paths.first()
                && let Some(first_img) = report.rendered_pages.first()
            {
                if report.rendered_pages.len() == 1 {
                    println!(
                        "Exported deliverable `{deliverable_id}` to {} ({}x{})",
                        only_path.display(),
                        first_img.width,
                        first_img.height
                    );
                } else {
                    println!(
                        "Exported deliverable `{deliverable_id}` ({} pages) to {}",
                        report.rendered_pages.len(),
                        only_path.display()
                    );
                }
            } else {
                for (idx, (path, img)) in report
                    .output_paths
                    .iter()
                    .zip(report.rendered_pages.iter())
                    .enumerate()
                {
                    println!(
                        "Exported deliverable `{deliverable_id}` page {} to {} ({}x{})",
                        idx.saturating_add(1),
                        path.display(),
                        img.width,
                        img.height
                    );
                }
            }
            Ok(())
        }
        TopCommand::RenderFrame(RenderFrameArgs {
            t,
            project,
            composition,
            deliverable,
            out,
        }) => {
            if t < 0 {
                return Err(CliError::Doc(DocError::InvalidField {
                    field: "t",
                    reason: "render-frame timestamp cannot be negative",
                }));
            }
            if composition.is_some() && deliverable.is_some() {
                return Err(CliError::ConflictingRenderTarget);
            }

            let ticks = Ticks::new(t);
            let (canonical_dir, doc) = load_project_dir(&project)?;

            let rel_out = out.unwrap_or_else(|| format!("frame-{t}.png"));
            let output_path = resolve_project_export_path(&canonical_dir, &rel_out)?;

            let frame = if let Some(deliv_id) = deliverable {
                eval_deliverable_at(&doc, &deliv_id, ticks)?
            } else if let Some(comp_id) = composition {
                eval(&doc, &comp_id, ticks)?
            } else if doc.deliverables.len() == 1 {
                let sole_deliv = doc
                    .deliverables
                    .keys()
                    .next()
                    .ok_or(CliError::NoDeliverables)?;
                eval_deliverable_at(&doc, sole_deliv, ticks)?
            } else {
                match doc.compositions.len() {
                    0 => return Err(CliError::NoCompositions),
                    1 => {
                        let sole_comp = doc
                            .compositions
                            .keys()
                            .next()
                            .ok_or(CliError::NoCompositions)?;
                        eval(&doc, sole_comp, ticks)?
                    }
                    count => return Err(CliError::AmbiguousComposition { count }),
                }
            };

            let gpu = OffscreenGpu::new()?;
            let mut renderer = SceneRenderer::new();
            renderer.ensure_device(gpu.device_key(), gpu.device());

            for layer in &frame.layers {
                if let EvaluatedLayer::Video(vlayer) = layer {
                    let media =
                        doc.media
                            .get(&vlayer.media_id)
                            .ok_or_else(|| DocError::MissingReference {
                                kind: "smart_media",
                                id: vlayer.media_id.clone(),
                            })?;
                    let source_path = resolve_smart_media_path(&canonical_dir, media)?;
                    let decoded = decode_frame_at(&source_path, vlayer.source_time)?;
                    let color_space = match decoded.color_space {
                        ColorSpace::Bt709 => YuvColorSpace::Bt709,
                        ColorSpace::Bt601 => YuvColorSpace::Bt601,
                    };
                    let color_range = match decoded.color_range {
                        ColorRange::Limited => YuvColorRange::Limited,
                        ColorRange::Full => YuvColorRange::Full,
                    };
                    let yuv_key = yuv_layer_cache_key(&vlayer.track_id, &vlayer.clip_id);
                    renderer.upload_yuv420p(
                        gpu.device(),
                        gpu.queue(),
                        &yuv_key,
                        Yuv420pPlaneData {
                            width: decoded.width,
                            height: decoded.height,
                            y_plane: &decoded.y_plane,
                            u_plane: &decoded.u_plane,
                            v_plane: &decoded.v_plane,
                            y_stride: decoded.y_stride,
                            uv_stride: decoded.uv_stride,
                            color_space,
                            color_range,
                        },
                    )?;
                }
            }

            let rendered =
                gpu.export_frame_png(&mut renderer, &canonical_dir, &frame, &output_path)?;

            println!(
                "Rendered frame at t={t} for `{}` to {} ({}x{})",
                frame.composition_id,
                output_path.display(),
                rendered.width,
                rendered.height
            );
            Ok(())
        }
        TopCommand::Tx(TxArgs { command }) => match command {
            TxCommand::Apply(TxApplyArgs {
                project,
                file,
                inline,
                json,
            }) => {
                let tx = match (file, inline) {
                    (Some(path), None) => {
                        validate_no_traversal(&path)?;
                        let meta = std::fs::metadata(&path).map_err(|source| CliError::Io {
                            path: path.clone(),
                            source,
                        })?;
                        if !meta.is_file() {
                            return Err(CliError::NotAFile { path });
                        }
                        let bytes = read_bounded_file(
                            &path,
                            ParseLimits {
                                max_bytes: DEFAULT_MAX_PROTO_JSON_BYTES,
                                max_depth: DEFAULT_MAX_PROTO_JSON_DEPTH,
                            },
                        )?;
                        Transaction::from_json_bytes(&bytes)?
                    }
                    (None, Some(raw)) => Transaction::from_json_bytes(raw.as_bytes())?,
                    _ => return Err(CliError::MissingTransactionInput),
                };

                let abs_project = absolutize_validated(project)?;
                let resolved_runtime_dir =
                    absolutize_validated(resolve_runtime_dir(runtime_dir, config_dir.clone())?)?;
                let resp = block_on_daemon(async {
                    let client =
                        DaemonClient::connect_or_spawn(&resolved_runtime_dir, config_dir.as_deref(), None)
                            .await?;
                    client.dispatch_tx(&abs_project, tx).await
                })?;

                let diff = resp.diff;
                if json {
                    print!("{}", diff.to_json_pretty()?);
                } else {
                    println!(
                        "Committed `{}` -> revision {} ({} op(s))",
                        diff.label,
                        diff.revision,
                        diff.ops.len()
                    );
                }
                Ok(())
            }
        },
        TopCommand::Undo(HistoryArgs { project, json }) => {
            let abs_project = absolutize_validated(project)?;
            let resolved_runtime_dir =
                absolutize_validated(resolve_runtime_dir(runtime_dir, config_dir.clone())?)?;
            let resp = block_on_daemon(async {
                let client = DaemonClient::connect_or_spawn(
                    &resolved_runtime_dir,
                    config_dir.as_deref(),
                    None,
                )
                .await?;
                client.undo(&abs_project).await
            })?;

            let diff = resp.diff;
            if json {
                print!("{}", diff.to_json_pretty()?);
            } else {
                println!(
                    "Undid `{}` -> revision {} ({} op(s))",
                    diff.label,
                    diff.revision,
                    diff.ops.len()
                );
            }
            Ok(())
        }
        TopCommand::Redo(HistoryArgs { project, json }) => {
            let abs_project = absolutize_validated(project)?;
            let resolved_runtime_dir =
                absolutize_validated(resolve_runtime_dir(runtime_dir, config_dir.clone())?)?;
            let resp = block_on_daemon(async {
                let client = DaemonClient::connect_or_spawn(
                    &resolved_runtime_dir,
                    config_dir.as_deref(),
                    None,
                )
                .await?;
                client.redo(&abs_project).await
            })?;

            let diff = resp.diff;
            if json {
                print!("{}", diff.to_json_pretty()?);
            } else {
                println!(
                    "Redid `{}` -> revision {} ({} op(s))",
                    diff.label,
                    diff.revision,
                    diff.ops.len()
                );
            }
            Ok(())
        }
        TopCommand::Daemon(DaemonArgs { command }) => {
            let resolved_runtime_dir =
                absolutize_validated(resolve_runtime_dir(runtime_dir, config_dir)?)?;
            match command {
                DaemonCommand::Status => {
                    let (info, health) = block_on_daemon(async {
                        let client = DaemonClient::connect_existing(&resolved_runtime_dir).await?;
                        let health = client.health().await?;
                        Ok((client.discovery().clone(), health))
                    })?;
                    println!(
                        "zondad running (pid={}, port={}, protocol_version={}, status={})",
                        info.pid, info.port, health.protocol_version, health.status
                    );
                    Ok(())
                }
                DaemonCommand::Stop => {
                    block_on_daemon(async {
                        let client = DaemonClient::connect_existing(&resolved_runtime_dir).await?;
                        client.shutdown().await
                    })?;
                    println!("Stopped zondad");
                    Ok(())
                }
            }
        }
        TopCommand::Snapshot(SnapshotArgs { command }) => match command {
            SnapshotCommand::Create(SnapshotCreateArgs {
                label,
                auto,
                project,
                json,
            }) => {
                let mut engine = ProjectEngine::open(&project)?;
                let now = now_rfc3339();
                let meta = if auto {
                    engine.create_auto_snapshot(label.as_deref(), now)?
                } else {
                    let explicit = label.ok_or(CliError::MissingSnapshotLabel)?;
                    engine.create_named_snapshot(explicit, now)?
                };
                if json {
                    let rendered = serde_json::to_string_pretty(&meta)
                        .map_err(|source| CliError::MalformedSnapshotJson { source })?;
                    println!("{rendered}");
                } else {
                    println!(
                        "Created {} snapshot `{}` (\"{}\", rev {}, {} bytes)",
                        meta.kind.as_str(),
                        meta.snapshot_id,
                        meta.label,
                        meta.revision,
                        meta.compressed_bytes
                    );
                }
                Ok(())
            }
            SnapshotCommand::Ls(SnapshotLsArgs { project, json }) => {
                let engine = ProjectEngine::open(&project)?;
                let snapshots = engine.list_snapshots()?;
                if json {
                    let rendered = serde_json::to_string_pretty(&snapshots)
                        .map_err(|source| CliError::MalformedSnapshotJson { source })?;
                    println!("{rendered}");
                } else if snapshots.is_empty() {
                    println!("No snapshots.");
                } else {
                    for SnapshotMetadata {
                        snapshot_id,
                        label,
                        kind,
                        created_at,
                        revision,
                        uncompressed_bytes: _,
                        compressed_bytes,
                        payload_sha256: _,
                    } in &snapshots
                    {
                        println!(
                            "{snapshot_id}\t{}\trev:{revision}\t{created_at}\t{compressed_bytes}B\t{label}",
                            kind.as_str()
                        );
                    }
                }
                Ok(())
            }
            SnapshotCommand::Restore(SnapshotRestoreArgs { id, project, json }) => {
                let mut engine = ProjectEngine::open(&project)?;
                let diff = engine.restore_snapshot(&id)?;
                if json {
                    print!("{}", diff.to_json_pretty()?);
                } else {
                    println!(
                        "Restored snapshot `{id}` -> revision {} ({} op(s))",
                        diff.revision,
                        diff.ops.len()
                    );
                }
                Ok(())
            }
        },
    }
}

fn block_on_daemon<F, T>(future: F) -> Result<T, CliError>
where
    F: std::future::Future<Output = Result<T, zondad::DaemonError>>,
{
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|source| CliError::Io {
            path: PathBuf::from("tokio-runtime"),
            source,
        })?;
    Ok(rt.block_on(future)?)
}

fn absolutize_validated(path: PathBuf) -> Result<PathBuf, CliError> {
    validate_no_traversal(&path)?;
    if path.is_absolute() {
        return Ok(path);
    }
    let cwd = env::current_dir().map_err(|source| CliError::Io {
        path: PathBuf::from("."),
        source,
    })?;
    Ok(cwd.join(path))
}

fn select_export_format(
    png: bool,
    jpg: bool,
    webp: bool,
    pdf: bool,
) -> Result<ExportFormat, CliError> {
    let mut selected: Option<ExportFormat> = None;
    for (enabled, fmt) in [
        (png, ExportFormat::Png),
        (jpg, ExportFormat::Jpg),
        (webp, ExportFormat::Webp),
        (pdf, ExportFormat::Pdf),
    ] {
        if enabled {
            if selected.is_some() {
                return Err(CliError::MultipleExportFormats);
            }
            selected = Some(fmt);
        }
    }
    selected.ok_or(CliError::MissingExportFormat)
}

fn derive_media_id(
    source: &Path,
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
