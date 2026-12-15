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

use std::collections::HashMap;
use std::env;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Parser;
use serde::Serialize;
use zonda_doc::{
    CompositionKind, DocError, EvaluatedLayer, ExportFormat, ParseLimits, eval, eval_audio_plan,
    eval_deliverable_at, eval_deliverable_pages, eval_static_composition_pages,
    format_export_page_rel_path, load_project_dir, read_bounded_file, resolve_export_path_in_dir,
    resolve_project_export_path, resolve_smart_media_path, save_project_dir, validate_no_traversal,
};
use zonda_engine::{ProjectEngine, SnapshotMetadata};
use zonda_media::{
    AudioEncodeConfig, ColorRange, ColorSpace, ExportJobProgress, ImportOptions, Mp4EncodeConfig,
    TARGET_AUDIO_SAMPLE_RATE, VideoDecoderSession, decode_frame_at, mix_audio_plan,
    open_h264_mp4_encoder_in_dir, open_project_h264_mp4_encoder, smart_media_import,
    ticks_to_sample_ceil, ticks_to_sample_floor,
};
use zonda_proto::{
    DEFAULT_MAX_PROTO_JSON_BYTES, DEFAULT_MAX_PROTO_JSON_DEPTH, Transaction, TranscriptCutMode,
    TranscriptCutSpan,
};
use zonda_render::{
    OffscreenGpu, SceneRenderer, Yuv420pPlaneData, YuvColorRange, YuvColorSpace,
    yuv_layer_cache_key,
};
use zonda_time::Ticks;
use zondad::{
    ConsolidateMediaRequest, DaemonClient, RelinkMediaRequest, TranscriptCutRequest,
    resolve_config_dir, resolve_projects_dir, resolve_runtime_dir,
};

use crate::cli::{
    Cli, CliTranscriptCutMode, DaemonArgs, DaemonCommand, ExportArgs, HistoryArgs, ImportArgs,
    MediaArgs, MediaCommand, MediaConsolidateArgs, MediaRelinkArgs, MediaStatusArgs, ProjectArgs,
    ProjectCommand, RenderFrameArgs, SnapshotArgs, SnapshotCommand, SnapshotCreateArgs,
    SnapshotLsArgs, SnapshotRestoreArgs, TopCommand, TranscriptArgs, TranscriptCommand,
    TranscriptCutArgs, TxApplyArgs, TxArgs, TxCommand,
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
                ProjectCommand::Open { path, json } => {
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

                    if json {
                        let rendered = serde_json::to_string_pretty(&resp)
                            .map_err(|source| CliError::MalformedMediaJson { source })?;
                        println!("{rendered}");
                    } else {
                        println!("Opened project `{}` at {}", resp.title, resp.project_dir);
                        if !resp.missing_media.is_empty() {
                            println!(
                                "Missing media detected ({} asset(s)):",
                                resp.missing_media.len()
                            );
                            for item in &resp.missing_media {
                                println!(
                                    "  {} ({:?}): {} [sha256={}, size={}B]",
                                    item.media_id,
                                    item.reason,
                                    item.expected_path,
                                    item.last_known_sha256,
                                    item.last_known_size_bytes
                                );
                            }
                        }
                    }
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
        TopCommand::Media(MediaArgs { command }) => match command {
            MediaCommand::Status(MediaStatusArgs { project, json }) => {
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
                    client.media_status(&abs_project).await
                })?;

                if json {
                    let rendered = serde_json::to_string_pretty(&resp)
                        .map_err(|source| CliError::MalformedMediaJson { source })?;
                    println!("{rendered}");
                } else if resp.missing_media.is_empty() {
                    println!(
                        "All {} smart media asset(s) resolved cleanly in {}.",
                        resp.total_media, resp.project_dir
                    );
                } else {
                    println!(
                        "Missing media: {} of {} asset(s) missing in {}:",
                        resp.missing_media.len(),
                        resp.total_media,
                        resp.project_dir
                    );
                    for item in &resp.missing_media {
                        println!(
                            "  {}\t{:?}\t{}\tsha256={}\tsize={}B",
                            item.media_id,
                            item.reason,
                            item.expected_path,
                            item.last_known_sha256,
                            item.last_known_size_bytes
                        );
                    }
                }
                Ok(())
            }
            MediaCommand::Relink(MediaRelinkArgs {
                project,
                id,
                path,
                search_dir,
                require_checksum,
                json,
            }) => {
                let abs_project = absolutize_validated(project)?;
                let abs_path = match path {
                    Some(p) => Some(absolutize_validated(p)?.to_string_lossy().into_owned()),
                    None => None,
                };
                let abs_search = match search_dir {
                    Some(d) => Some(absolutize_validated(d)?.to_string_lossy().into_owned()),
                    None => None,
                };
                let resolved_runtime_dir =
                    absolutize_validated(resolve_runtime_dir(runtime_dir, config_dir.clone())?)?;
                let req = RelinkMediaRequest {
                    project_dir: abs_project.to_string_lossy().into_owned(),
                    media_id: id,
                    candidate_path: abs_path,
                    search_dir: abs_search,
                    require_checksum_match: require_checksum,
                };
                let resp = block_on_daemon(async {
                    let client = DaemonClient::connect_or_spawn(
                        &resolved_runtime_dir,
                        config_dir.as_deref(),
                        None,
                    )
                    .await?;
                    client.relink_media(&req).await
                })?;

                if json {
                    let rendered = serde_json::to_string_pretty(&resp)
                        .map_err(|source| CliError::MalformedMediaJson { source })?;
                    println!("{rendered}");
                } else if resp.relinked.is_empty() {
                    println!(
                        "No media assets relinked (remaining missing: {}).",
                        resp.missing_media.len()
                    );
                } else {
                    for entry in &resp.relinked {
                        println!(
                            "Relinked `{}` -> {} ({:?}, rev {})",
                            entry.media_id, entry.new_path, entry.match_kind, resp.revision
                        );
                    }
                    if !resp.missing_media.is_empty() {
                        println!(
                            "Remaining missing media: {}",
                            resp.missing_media.len()
                        );
                    }
                }
                Ok(())
            }
            MediaCommand::Consolidate(MediaConsolidateArgs { project, ids, json }) => {
                let abs_project = absolutize_validated(project)?;
                let resolved_runtime_dir =
                    absolutize_validated(resolve_runtime_dir(runtime_dir, config_dir.clone())?)?;
                let req = ConsolidateMediaRequest {
                    project_dir: abs_project.to_string_lossy().into_owned(),
                    media_ids: ids,
                };
                let resp = block_on_daemon(async {
                    let client = DaemonClient::connect_or_spawn(
                        &resolved_runtime_dir,
                        config_dir.as_deref(),
                        None,
                    )
                    .await?;
                    client.consolidate_media(&req).await
                })?;

                if json {
                    let rendered = serde_json::to_string_pretty(&resp)
                        .map_err(|source| CliError::MalformedMediaJson { source })?;
                    println!("{rendered}");
                } else if resp.consolidated.is_empty() {
                    println!(
                        "All {} media asset(s) are already consolidated in assets/.",
                        resp.already_local_count
                    );
                } else {
                    for entry in &resp.consolidated {
                        println!(
                            "Consolidated `{}` -> {} ({:?}, {}B, rev {})",
                            entry.media_id,
                            entry.new_path,
                            entry.storage,
                            entry.size_bytes,
                            resp.revision
                        );
                    }
                }
                Ok(())
            }
        },
        TopCommand::Transcript(TranscriptArgs { command }) => match command {
            TranscriptCommand::Cut(TranscriptCutArgs {
                project,
                composition,
                transcript,
                mode,
                words,
                silences,
                silences_over_ms,
                silences_over_ticks,
                timeline_offset_ticks,
                label,
                json,
            }) => {
                let abs_project = absolutize_validated(project)?;
                let cut_mode = match mode {
                    CliTranscriptCutMode::DeleteSpans => TranscriptCutMode::DeleteSpans,
                    CliTranscriptCutMode::KeepSpans => TranscriptCutMode::KeepSpans,
                };
                let mut spans = Vec::new();
                for raw in words {
                    spans.push(parse_word_span_arg(&raw)?);
                }
                for raw in silences {
                    spans.push(parse_silence_arg(&raw)?);
                }
                if let Some(ms_val) = silences_over_ms {
                    let min_duration = Ticks::from_millis(ms_val)?;
                    spans.push(TranscriptCutSpan::SilencesOver { min_duration });
                }
                if let Some(ticks_val) = silences_over_ticks {
                    spans.push(TranscriptCutSpan::SilencesOver {
                        min_duration: Ticks::new(ticks_val),
                    });
                }
                let timeline_offset = timeline_offset_ticks.map(Ticks::new);

                let resolved_runtime_dir =
                    absolutize_validated(resolve_runtime_dir(runtime_dir, config_dir.clone())?)?;
                let req = TranscriptCutRequest {
                    project_dir: abs_project.to_string_lossy().into_owned(),
                    composition_id: composition,
                    transcript_id: transcript,
                    mode: cut_mode,
                    spans,
                    timeline_offset,
                    label,
                };
                let resp = block_on_daemon(async {
                    let client = DaemonClient::connect_or_spawn(
                        &resolved_runtime_dir,
                        config_dir.as_deref(),
                        None,
                    )
                    .await?;
                    client.transcript_cut(&req).await
                })?;

                if json {
                    let rendered = serde_json::to_string_pretty(&resp)
                        .map_err(|source| CliError::MalformedMediaJson { source })?;
                    println!("{rendered}");
                } else {
                    println!(
                        "Cut transcript `{}` ({} range(s) removed, {} words remaining, rev {})",
                        resp.transcript.id,
                        resp.removed_ranges.len(),
                        resp.remaining_word_count,
                        resp.revision
                    );
                }
                Ok(())
            }
        },
        TopCommand::Export(ExportArgs {
            png,
            jpg,
            webp,
            pdf,
            mp4,
            project,
            deliverable,
            composition,
            out,
            out_dir,
            json,
        }) => {
            let format = select_export_format(png, jpg, webp, pdf, mp4)?;
            if deliverable.is_some() && composition.is_some() {
                return Err(CliError::ConflictingRenderTarget);
            }

            let (canonical_dir, doc) = load_project_dir(&project)?;

            if format == ExportFormat::Mp4 {
                return run_mp4_export(
                    &canonical_dir,
                    &doc,
                    deliverable,
                    composition,
                    out,
                    out_dir.as_deref(),
                    json,
                );
            }

            let (target_id, scenes) = if let Some(comp_id) = composition {
                let scenes = eval_static_composition_pages(&doc, &comp_id)?;
                (comp_id, scenes)
            } else {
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
                (deliverable_id, scenes)
            };

            let page_count = scenes.len();
            let base_rel_out = match out {
                Some(explicit) => explicit,
                None => {
                    if format == ExportFormat::Pdf || page_count == 1 {
                        format!("{target_id}.{}", format.extension())
                    } else {
                        target_id.clone()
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

            if json {
                let payload = serde_json::json!({
                    "target_id": target_id,
                    "format": format,
                    "output_paths": report
                        .output_paths
                        .iter()
                        .map(|p| p.display().to_string())
                        .collect::<Vec<_>>(),
                    "page_count": report.rendered_pages.len(),
                });
                let rendered = serde_json::to_string_pretty(&payload)
                    .map_err(|source| CliError::MalformedExportJson { source })?;
                println!("{rendered}");
            } else if report.output_paths.len() == 1
                && let Some(only_path) = report.output_paths.first()
                && let Some(first_img) = report.rendered_pages.first()
            {
                if report.rendered_pages.len() == 1 {
                    println!(
                        "Exported deliverable `{target_id}` to {} ({}x{})",
                        only_path.display(),
                        first_img.width,
                        first_img.height
                    );
                } else {
                    println!(
                        "Exported deliverable `{target_id}` ({} pages) to {}",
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
                        "Exported deliverable `{target_id}` page {} to {} ({}x{})",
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

#[derive(Debug, Serialize)]
struct Mp4ExportCliOutput {
    output_path: String,
    width: u32,
    height: u32,
    frames_encoded: u64,
    encoder_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    audio_encoder_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    audio_samples_encoded: Option<u64>,
    progress: ExportJobProgress,
}

fn run_mp4_export(
    canonical_dir: &Path,
    doc: &zonda_doc::Project,
    deliverable: Option<String>,
    composition: Option<String>,
    out: Option<String>,
    out_dir: Option<&Path>,
    json: bool,
) -> Result<(), CliError> {
    doc.validate()?;

    let (target_id, deliv_id_opt, composition_id, output_override) =
        if let Some(deliv_id) = deliverable {
            let deliv =
                doc.deliverables
                    .get(&deliv_id)
                    .ok_or_else(|| DocError::MissingReference {
                        kind: "deliverable",
                        id: deliv_id.clone(),
                    })?;
            (
                deliv_id.clone(),
                Some(deliv_id),
                deliv.composition_id.clone(),
                Some((deliv.width, deliv.height)),
            )
        } else if let Some(comp_id) = composition {
            if !doc.compositions.contains_key(&comp_id) {
                return Err(CliError::Doc(DocError::MissingReference {
                    kind: "composition",
                    id: comp_id,
                }));
            }
            (comp_id.clone(), None, comp_id, None)
        } else if doc.deliverables.len() == 1 {
            let deliv = doc
                .deliverables
                .values()
                .next()
                .ok_or(CliError::NoDeliverables)?;
            (
                deliv.id.clone(),
                Some(deliv.id.clone()),
                deliv.composition_id.clone(),
                Some((deliv.width, deliv.height)),
            )
        } else if doc.deliverables.is_empty() && doc.compositions.len() == 1 {
            let comp = doc
                .compositions
                .values()
                .next()
                .ok_or(CliError::NoCompositions)?;
            (comp.id.clone(), None, comp.id.clone(), None)
        } else if doc.deliverables.len() > 1 {
            return Err(CliError::AmbiguousDeliverable {
                count: doc.deliverables.len(),
            });
        } else if doc.compositions.len() > 1 {
            return Err(CliError::AmbiguousComposition {
                count: doc.compositions.len(),
            });
        } else {
            return Err(CliError::NoDeliverables);
        };

    let comp = doc
        .compositions
        .get(&composition_id)
        .ok_or_else(|| DocError::MissingReference {
            kind: "composition",
            id: composition_id.clone(),
        })?;
    let timeline = match &comp.body {
        CompositionKind::Timed { timeline } => timeline,
        CompositionKind::Static { pages: _ } => {
            return Err(CliError::Doc(DocError::InvalidField {
                field: "composition.body",
                reason: "MP4 export requires a timed composition",
            }));
        }
    };

    let (output_width, output_height) =
        output_override.unwrap_or((timeline.width, timeline.height));
    let total_frames = timeline.frame_count()?;
    let audio_plan = eval_audio_plan(doc, &composition_id)?;

    let mut encode_config =
        Mp4EncodeConfig::new(output_width, output_height, timeline.frame_rate, total_frames);
    encode_config.validate()?;

    let base_rel_out = out.unwrap_or_else(|| format!("{target_id}.mp4"));
    let rel_out = format_export_page_rel_path(&base_rel_out, ExportFormat::Mp4, 0, 1)?;

    // Pre-validate output path strictly before creating directories or initializing GPU/FFmpeg.
    match out_dir {
        Some(dir) => {
            let _ = resolve_export_path_in_dir(dir, &rel_out)?;
        }
        None => {
            let _ = resolve_project_export_path(canonical_dir, &rel_out)?;
        }
    }

    let mut mixed_audio = mix_audio_plan(canonical_dir, doc, &audio_plan)?;
    if let Some(pcm) = mixed_audio.as_mut() {
        let video_duration = timeline.frame_tick(total_frames)?;
        let target_frames =
            usize::try_from(ticks_to_sample_ceil(video_duration, TARGET_AUDIO_SAMPLE_RATE)?)
                .unwrap_or(pcm.frame_count());
        let target_samples = target_frames.saturating_mul(2);
        if pcm.samples.len() < target_samples {
            pcm.samples.resize(target_samples, 0.0);
        }
        encode_config = encode_config.with_audio(AudioEncodeConfig::stereo_48khz());
        encode_config.validate()?;
    }

    let gpu = OffscreenGpu::new()?;
    let mut renderer = SceneRenderer::new();
    renderer.ensure_device(gpu.device_key(), gpu.device());

    let mut encoder = match out_dir {
        Some(dir) => open_h264_mp4_encoder_in_dir(dir, &rel_out, encode_config, None)?,
        None => open_project_h264_mp4_encoder(canonical_dir, &rel_out, encode_config, None)?,
    };

    const MAX_CACHED_VIDEO_DECODERS: usize = 16;
    let mut video_decoders: HashMap<PathBuf, VideoDecoderSession> = HashMap::new();
    let mut audio_frames_fed: usize = 0;

    for frame_idx in 0..total_frames {
        let ticks = timeline.frame_tick(frame_idx)?;
        let frame = match deliv_id_opt.as_deref() {
            Some(deliv_id) => eval_deliverable_at(doc, deliv_id, ticks)?,
            None => eval(doc, &composition_id, ticks)?,
        };

        for layer in &frame.layers {
            if let EvaluatedLayer::Video(vlayer) = layer {
                let media =
                    doc.media
                        .get(&vlayer.media_id)
                        .ok_or_else(|| DocError::MissingReference {
                            kind: "smart_media",
                            id: vlayer.media_id.clone(),
                        })?;
                let source_path = resolve_smart_media_path(canonical_dir, media)?;
                if !video_decoders.contains_key(&source_path)
                    && video_decoders.len() >= MAX_CACHED_VIDEO_DECODERS
                {
                    video_decoders.clear();
                }
                let session = match video_decoders.entry(source_path.clone()) {
                    std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                    std::collections::hash_map::Entry::Vacant(entry) => {
                        entry.insert(VideoDecoderSession::open(&source_path)?)
                    }
                };
                let decoded = session.decode_at(vlayer.source_time)?;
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

        let rendered = gpu.render_frame_rgba(&mut renderer, canonical_dir, &frame)?;
        encoder.encode_rgba_frame(&rendered.pixels, frame_idx)?;

        if let Some(pcm) = mixed_audio.as_ref() {
            let next_ticks = timeline.frame_tick(frame_idx.saturating_add(1))?;
            let target_audio_frames =
                usize::try_from(ticks_to_sample_floor(next_ticks, TARGET_AUDIO_SAMPLE_RATE)?)
                    .unwrap_or(pcm.frame_count())
                    .min(pcm.frame_count());
            if target_audio_frames > audio_frames_fed {
                let start_idx = audio_frames_fed.saturating_mul(2);
                let end_idx = target_audio_frames.saturating_mul(2);
                if let Some(chunk) = pcm.samples.get(start_idx..end_idx) {
                    encoder.encode_audio_pcm_f32(chunk)?;
                }
                audio_frames_fed = target_audio_frames;
            }
        }
    }

    if let Some(pcm) = mixed_audio.as_ref()
        && audio_frames_fed < pcm.frame_count()
    {
        let start_idx = audio_frames_fed.saturating_mul(2);
        if let Some(tail) = pcm.samples.get(start_idx..) {
            encoder.encode_audio_pcm_f32(tail)?;
        }
    }

    let report = encoder.finish()?;

    if json {
        let payload = Mp4ExportCliOutput {
            output_path: report.output_path.display().to_string(),
            width: report.width,
            height: report.height,
            frames_encoded: report.frames_encoded,
            encoder_name: report.encoder_name,
            audio_encoder_name: report.audio_encoder_name.clone(),
            audio_samples_encoded: report
                .audio_encoder_name
                .as_ref()
                .map(|_| report.audio_samples_encoded),
            progress: report.progress,
        };
        let rendered = serde_json::to_string_pretty(&payload)
            .map_err(|source| CliError::MalformedExportJson { source })?;
        println!("{rendered}");
    } else {
        match report.audio_encoder_name.as_deref() {
            Some(audio_enc) => println!(
                "Exported `{target_id}` ({} frames, {}x{}, {} + {}) to {}",
                report.frames_encoded,
                report.width,
                report.height,
                report.encoder_name,
                audio_enc,
                report.output_path.display()
            ),
            None => println!(
                "Exported `{target_id}` ({} frames, {}x{}, {}) to {}",
                report.frames_encoded,
                report.width,
                report.height,
                report.encoder_name,
                report.output_path.display()
            ),
        }
    }

    Ok(())
}

fn select_export_format(
    png: bool,
    jpg: bool,
    webp: bool,
    pdf: bool,
    mp4: bool,
) -> Result<ExportFormat, CliError> {
    let mut selected: Option<ExportFormat> = None;
    for (enabled, fmt) in [
        (png, ExportFormat::Png),
        (jpg, ExportFormat::Jpg),
        (webp, ExportFormat::Webp),
        (pdf, ExportFormat::Pdf),
        (mp4, ExportFormat::Mp4),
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

fn parse_word_span_arg(raw: &str) -> Result<TranscriptCutSpan, CliError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CliError::InvalidTranscriptCutArg {
            arg: raw.to_string(),
            reason: "word span cannot be empty (expected `IDX`, `START..=END`, or `START-END`)",
        });
    }
    let pair = trimmed
        .split_once("..=")
        .or_else(|| trimmed.split_once('-'));
    match pair {
        Some((start_str, end_str)) => {
            let start_index =
                start_str
                    .trim()
                    .parse::<u32>()
                    .map_err(|_| CliError::InvalidTranscriptCutArg {
                        arg: raw.to_string(),
                        reason: "start word index must be a non-negative u32 integer",
                    })?;
            let end_index =
                end_str
                    .trim()
                    .parse::<u32>()
                    .map_err(|_| CliError::InvalidTranscriptCutArg {
                        arg: raw.to_string(),
                        reason: "end word index must be a non-negative u32 integer",
                    })?;
            Ok(TranscriptCutSpan::Words {
                start_index,
                end_index,
            })
        }
        None => {
            let index = trimmed
                .parse::<u32>()
                .map_err(|_| CliError::InvalidTranscriptCutArg {
                    arg: raw.to_string(),
                    reason: "word index must be a non-negative u32 integer or `START..=END` span",
                })?;
            Ok(TranscriptCutSpan::Words {
                start_index: index,
                end_index: index,
            })
        }
    }
}

fn parse_silence_arg(raw: &str) -> Result<TranscriptCutSpan, CliError> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("leading") {
        return Ok(TranscriptCutSpan::Silence {
            after_word_index: None,
        });
    }
    let idx = trimmed
        .parse::<u32>()
        .map_err(|_| CliError::InvalidTranscriptCutArg {
            arg: raw.to_string(),
            reason: "silence target must be `leading` or a non-negative u32 word index",
        })?;
    Ok(TranscriptCutSpan::Silence {
        after_word_index: Some(idx),
    })
}
