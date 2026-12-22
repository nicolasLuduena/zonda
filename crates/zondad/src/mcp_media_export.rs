//! MCP Smart Media, Whisper transcription, and Export Job tool implementations (Issue #114 Wave 1).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Serialize;
use serde_json::Value;
use zonda_acp::TurnSnapshotContext;
use zonda_doc::{
    CompositionKind, DocError, ExportFormat, MediaKind, MediaStorage, inspect_missing_media,
    probe_font_file, resolve_project_asset_path, resolve_smart_media_path, save_transcript_asset,
    validate_bcp47_language_tag, validate_identifier, validate_label, validate_no_traversal,
};
use zonda_engine::EngineError;
use zonda_media::{
    ImportOptions, MediaError, RelinkOptions, RelinkOutcome, consolidate_project_media, extract_audio_to_wav,
    relink_smart_media, smart_media_import,
};
use zonda_plugin::{
    BUILTIN_WHISPER_TOOL_ID, CaptionLayoutOptions, MediaToolKind, PluginError,
    build_transcript_caption_transaction, parse_whisper_output_bytes,
};
use zonda_proto::{Command, Transaction};
use zonda_time::Ticks;

use crate::error::DaemonError;
use crate::media_tool::{allocate_temp_audio_wav_path, run_media_tool_subprocess_with_secrets};
use crate::secrets::UserSecretStore;
use crate::protocol::{
    ConsolidateMediaResponse, ExportStartRequest, ImportMediaResponse, MediaStatusResponse,
    RelinkMediaResponse, TranscribeMediaResponse,
};
use crate::server::{
    AppState, derive_media_id, generate_default_transcript_id, rollback_imported_asset_file,
    snapshot_existing_asset_files,
};
use crate::tx_commit::commit_with_turn_context;

const MAX_EXPORT_OUTPUT_NAME_BYTES: usize = 256;
const MAX_EXPORT_JOB_ID_BYTES: usize = 128;

fn serialize_response<T: Serialize>(response: &T) -> Result<Value, DaemonError> {
    serde_json::to_value(response).map_err(|source| DaemonError::MalformedJson { source })
}

fn rollback_new_transcript_file(canonical_dir: &Path, asset_path: &str, existed_before: bool) {
    if existed_before {
        return;
    }
    if let Ok(saved_path) = resolve_project_asset_path(canonical_dir, asset_path) {
        let _ = fs::remove_file(saved_path);
    }
}

fn parse_export_format(raw: &str) -> Result<ExportFormat, DaemonError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "png" => Ok(ExportFormat::Png),
        "jpg" => Ok(ExportFormat::Jpg),
        "webp" => Ok(ExportFormat::Webp),
        "pdf" => Ok(ExportFormat::Pdf),
        "mp4" => Ok(ExportFormat::Mp4),
        _ => Err(DaemonError::InvalidExportRequest {
            reason: "unsupported export format (expected png, jpg, webp, pdf, or mp4)",
        }),
    }
}

fn validate_export_output_name(raw: &str) -> Result<(), DaemonError> {
    if raw.trim().is_empty() || raw.len() > MAX_EXPORT_OUTPUT_NAME_BYTES {
        return Err(DaemonError::InvalidExportRequest {
            reason: "output_name cannot be empty, whitespace, or exceed maximum allowed byte length",
        });
    }
    validate_no_traversal(Path::new(raw)).map_err(|_| DaemonError::InvalidExportRequest {
        reason: "output_name must be a safe relative path within exports/",
    })?;
    if raw.contains('\0') || raw.contains('\\') || raw.starts_with('/') {
        return Err(DaemonError::InvalidExportRequest {
            reason: "output_name must be a safe relative path within exports/",
        });
    }
    for segment in raw.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." || segment.starts_with('.') {
            return Err(DaemonError::InvalidExportRequest {
                reason: "output_name contains forbidden path segment",
            });
        }
    }
    Ok(())
}

fn validate_export_job_id(job_id: &str) -> Result<(), DaemonError> {
    let trimmed = job_id.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_EXPORT_JOB_ID_BYTES
        || trimmed.contains('\0')
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
    {
        return Err(DaemonError::InvalidExportRequest {
            reason: "invalid export job_id",
        });
    }
    Ok(())
}

/// Non-destructively imports a source media file into Smart Media and commits the mutation
/// atomically with turn-snapshot tracking and diff broadcast.
pub(crate) async fn import_media_tool(
    state: &AppState,
    canonical_dir: &Path,
    source_path: &str,
    media_id: Option<&str>,
    turn_context: Option<&TurnSnapshotContext>,
) -> Result<Value, DaemonError> {
    if source_path.trim().is_empty() || source_path.contains('\0') {
        return Err(DaemonError::InvalidMediaRequest {
            reason: "source_path must be a non-empty valid path",
        });
    }
    let source_path = PathBuf::from(source_path);
    validate_no_traversal(&source_path)?;
    if !source_path.is_absolute() {
        return Err(DaemonError::InvalidMediaRequest {
            reason: "source_path must be an absolute path",
        });
    }
    if let Some(id) = media_id {
        validate_identifier(id, "media_id")?;
    }

    // Reject symlinks explicitly before reading or importing any image/video/audio source.
    let lstat = fs::symlink_metadata(&source_path).map_err(|source| {
        if source.kind() == std::io::ErrorKind::NotFound {
            DaemonError::Media(MediaError::Io {
                path: source_path.clone(),
                source,
            })
        } else {
            DaemonError::Io {
                path: source_path.clone(),
                source,
            }
        }
    })?;
    if lstat.file_type().is_symlink() {
        return Err(DaemonError::Doc(DocError::PathTraversal {
            path: source_path,
        }));
    }
    if !lstat.is_file() {
        return Err(DaemonError::InvalidMediaRequest {
            reason: "source_path must refer to a regular file",
        });
    }

    let raw_dir = canonical_dir.to_string_lossy();
    let (canonical_dir, session_lock) = state.get_or_open_session(&raw_dir).await?;
    let mut session = session_lock.lock().await;
    state.reload_session_and_notify(&canonical_dir, &mut session)?;

    let media_id = match media_id {
        Some(id) => {
            if session.engine.project().media.contains_key(id) {
                return Err(DaemonError::Engine(EngineError::DuplicateId {
                    kind: "smart_media",
                    id: id.to_string(),
                }));
            }
            id.to_string()
        }
        None => derive_media_id(&source_path, &session.engine.project().media),
    };

    let existing_assets_before = snapshot_existing_asset_files(&canonical_dir);
    let dir_for_import = canonical_dir.clone();
    let src_for_import = source_path.clone();
    let id_for_import = media_id.clone();
    let (imported, font_family) = tokio::task::spawn_blocking(move || {
        let imported = smart_media_import(
            &dir_for_import,
            &src_for_import,
            &id_for_import,
            ImportOptions::default(),
        )?;
        // Text styles select a font by this name, which the Smart Media record does not carry.
        let font_family = (imported.kind == MediaKind::Font)
            .then(|| resolve_smart_media_path(&dir_for_import, &imported).ok())
            .flatten()
            .and_then(|asset| probe_font_file(&asset).ok())
            .map(|probe| probe.family_name);
        Ok((imported, font_family))
    })
    .await
    .map_err(|err| DaemonError::Transport {
        reason: format!("media import task failed: {err}"),
    })?
    .map_err(DaemonError::Media)?;

    let newly_created_asset = match imported.storage {
        MediaStorage::CopiedAsset | MediaStorage::ReflinkedAsset => {
            let candidate = canonical_dir.join(&imported.asset_path);
            let existed = existing_assets_before.contains(&candidate)
                || fs::canonicalize(&candidate)
                    .ok()
                    .is_some_and(|canon| existing_assets_before.contains(&canon));
            if existed { None } else { Some(candidate) }
        }
        MediaStorage::PathReference => None,
    };

    let tx = match Transaction::single(
        format!("Import smart media `{}`", imported.id),
        Command::AddSmartMedia {
            media: imported.clone(),
        },
    ) {
        Ok(tx) => tx,
        Err(err) => {
            if let Some(created) = newly_created_asset.as_deref() {
                rollback_imported_asset_file(&canonical_dir, created);
            }
            return Err(DaemonError::Proto(err));
        }
    };
    let diff = match commit_with_turn_context(state, &canonical_dir, &mut session, tx, turn_context)
        .await
    {
        Ok(diff) => diff,
        Err(err) => {
            if let Some(created) = newly_created_asset.as_deref() {
                rollback_imported_asset_file(&canonical_dir, created);
            }
            return Err(err);
        }
    };
    let base_revision = diff.base_revision;
    let revision = diff.revision;
    let missing_media =
        inspect_missing_media(&canonical_dir, session.engine.project()).unwrap_or_default();
    let project_dir = canonical_dir.to_string_lossy().into_owned();
    drop(session);

    let response = ImportMediaResponse {
        project_dir,
        media: imported,
        missing_media,
        base_revision,
        revision,
        diff,
    };
    let mut response = serialize_response(&response)?;
    if let (Some(font_family), Some(fields)) = (font_family, response.as_object_mut()) {
        fields.insert("font_family".to_string(), Value::String(font_family));
    }
    Ok(response)
}

/// Reports missing, broken, and path-referenced Smart Media records for a Project.
pub(crate) async fn media_status_tool(
    state: &AppState,
    canonical_dir: &Path,
) -> Result<Value, DaemonError> {
    let raw_dir = canonical_dir.to_string_lossy();
    let (canonical_dir, session_lock) = state.get_or_open_session(&raw_dir).await?;
    let mut session = session_lock.lock().await;
    state.reload_session_and_notify(&canonical_dir, &mut session)?;
    let project = session.engine.project();
    let total_media = project.media.len();
    let missing_media = inspect_missing_media(&canonical_dir, project)?;
    let project_dir = canonical_dir.to_string_lossy().into_owned();
    drop(session);

    let response = MediaStatusResponse {
        project_dir,
        total_media,
        missing_media,
    };
    serialize_response(&response)
}

/// Relinks an existing Smart Media record to a relocated source file without mutating the source.
pub(crate) async fn relink_media_tool(
    state: &AppState,
    canonical_dir: &Path,
    media_id: &str,
    new_source_path: &str,
    turn_context: Option<&TurnSnapshotContext>,
) -> Result<Value, DaemonError> {
    validate_identifier(media_id, "media_id")?;
    if new_source_path.trim().is_empty() || new_source_path.contains('\0') {
        return Err(DaemonError::InvalidMediaRequest {
            reason: "new_source_path must be a non-empty valid path",
        });
    }
    let candidate_path = PathBuf::from(new_source_path);
    validate_no_traversal(&candidate_path)?;
    if !candidate_path.is_absolute() {
        return Err(DaemonError::InvalidMediaRequest {
            reason: "new_source_path must be an absolute path",
        });
    }

    let lstat = fs::symlink_metadata(&candidate_path).map_err(|source| {
        if source.kind() == std::io::ErrorKind::NotFound {
            DaemonError::Media(MediaError::Io {
                path: candidate_path.clone(),
                source,
            })
        } else {
            DaemonError::Io {
                path: candidate_path.clone(),
                source,
            }
        }
    })?;
    if lstat.file_type().is_symlink() {
        return Err(DaemonError::Doc(DocError::PathTraversal {
            path: candidate_path,
        }));
    }
    if !lstat.is_file() {
        return Err(DaemonError::InvalidMediaRequest {
            reason: "new_source_path must refer to a regular file",
        });
    }

    let raw_dir = canonical_dir.to_string_lossy();
    let (canonical_dir, session_lock) = state.get_or_open_session(&raw_dir).await?;
    let mut session = session_lock.lock().await;
    state.reload_session_and_notify(&canonical_dir, &mut session)?;

    let existing = session
        .engine
        .project()
        .media
        .get(media_id)
        .cloned()
        .ok_or_else(|| {
            DaemonError::Media(MediaError::MediaNotFound {
                media_id: media_id.to_string(),
            })
        })?;

    let dir_for_probe = canonical_dir.clone();
    let outcome = tokio::task::spawn_blocking(move || {
        relink_smart_media(
            &dir_for_probe,
            &existing,
            &candidate_path,
            RelinkOptions {
                require_checksum_match: true,
            },
        )
    })
    .await
    .map_err(|err| DaemonError::Transport {
        reason: format!("relink task failed: {err}"),
    })?
    .map_err(DaemonError::Media)?;

    let tx = Transaction::single(
        format!("Relink missing media `{}`", outcome.media_id),
        Command::UpdateSmartMedia {
            media: outcome.media.clone(),
        },
    )
    .map_err(DaemonError::from);
    let committed = match tx {
        Ok(tx) => {
            commit_with_turn_context(state, &canonical_dir, &mut session, tx, turn_context).await
        }
        Err(err) => Err(err),
    };
    let diff = committed.inspect_err(|_| {
        RelinkOutcome::rollback_created_files(std::slice::from_ref(&outcome), &canonical_dir);
    })?;
    let base_revision = diff.base_revision;
    let revision = diff.revision;
    let missing_media =
        inspect_missing_media(&canonical_dir, session.engine.project()).unwrap_or_default();
    let project_dir = canonical_dir.to_string_lossy().into_owned();
    drop(session);

    let response = RelinkMediaResponse {
        project_dir,
        relinked: vec![outcome],
        missing_media,
        base_revision,
        revision,
        diff: Some(diff),
    };
    serialize_response(&response)
}

/// Consolidates external `PathReference` Smart Media assets into `<project>/assets/`.
pub(crate) async fn consolidate_media_tool(
    state: &AppState,
    canonical_dir: &Path,
    media_id: Option<&str>,
    turn_context: Option<&TurnSnapshotContext>,
) -> Result<Value, DaemonError> {
    let media_ids = match media_id {
        Some(id) => {
            validate_identifier(id, "media_id")?;
            vec![id.to_string()]
        }
        None => Vec::new(),
    };

    let raw_dir = canonical_dir.to_string_lossy();
    let (canonical_dir, session_lock) = state.get_or_open_session(&raw_dir).await?;
    let mut session = session_lock.lock().await;
    state.reload_session_and_notify(&canonical_dir, &mut session)?;

    let project_snapshot = session.engine.project().clone();
    let dir_for_consolidate = canonical_dir.clone();
    let report = tokio::task::spawn_blocking(move || {
        consolidate_project_media(&dir_for_consolidate, &project_snapshot, &media_ids)
    })
    .await
    .map_err(|err| DaemonError::Transport {
        reason: format!("consolidate task failed: {err}"),
    })?
    .map_err(DaemonError::Media)?;

    let project_dir = canonical_dir.to_string_lossy().into_owned();
    let already_local_count = report.already_local_count;
    if report.consolidated.is_empty() {
        let rev = session.engine.revision();
        drop(session);
        let response = ConsolidateMediaResponse {
            project_dir,
            consolidated: Vec::new(),
            already_local_count,
            base_revision: rev,
            revision: rev,
            diff: None,
        };
        return serialize_response(&response);
    }

    let commands: Vec<Command> = report
        .consolidated
        .iter()
        .map(|entry| Command::UpdateSmartMedia {
            media: entry.media.clone(),
        })
        .collect();
    let tx = match Transaction::new("Consolidate media into project", commands) {
        Ok(tx) => tx,
        Err(err) => {
            report.rollback_created_files(&canonical_dir);
            return Err(DaemonError::Proto(err));
        }
    };
    let diff = match commit_with_turn_context(state, &canonical_dir, &mut session, tx, turn_context)
        .await
    {
        Ok(diff) => diff,
        Err(err) => {
            report.rollback_created_files(&canonical_dir);
            return Err(err);
        }
    };
    let base_revision = diff.base_revision;
    let revision = diff.revision;
    drop(session);

    let response = ConsolidateMediaResponse {
        project_dir,
        consolidated: report.consolidated,
        already_local_count,
        base_revision,
        revision,
        diff: Some(diff),
    };
    serialize_response(&response)
}

fn validate_model_path(raw: Option<&str>) -> Result<Option<PathBuf>, DaemonError> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    if raw.trim().is_empty() || raw.contains('\0') {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "model_path must be a non-empty valid path",
        });
    }
    let path = PathBuf::from(raw);
    validate_no_traversal(&path)?;
    if !path.is_absolute() {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "model_path must be an absolute path",
        });
    }
    match fs::symlink_metadata(&path) {
        Ok(sym_meta) => {
            if sym_meta.file_type().is_symlink() {
                return Err(DaemonError::Doc(DocError::PathTraversal { path }));
            }
            if !sym_meta.is_file() {
                return Err(DaemonError::InvalidMediaToolRequest {
                    reason: "model_path must refer to a regular file",
                });
            }
            Ok(Some(
                fs::canonicalize(&path).map_err(|source| DaemonError::Io { path, source })?,
            ))
        }
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => Ok(Some(path)),
        Err(source) => Err(DaemonError::Io { path, source }),
    }
}

/// Options controlling a single Whisper transcription request shared by HTTP and MCP.
pub(crate) struct TranscribeMediaOptions<'a> {
    pub composition_id: &'a str,
    pub media_id: Option<&'a str>,
    pub source_path: Option<&'a str>,
    pub language: &'a str,
    pub tool_id: Option<&'a str>,
    pub model_path: Option<&'a str>,
    pub transcript_id: Option<&'a str>,
    pub track_id: Option<&'a str>,
    pub track_name: Option<&'a str>,
    pub config_dir_override: Option<&'a str>,
}

/// Transcribes a source media file via a configured external Whisper media tool (direct OS argv,
/// no shell), saves the transcript asset, and commits word-timed caption clips atomically.
pub(crate) async fn transcribe_media_response(
    state: &AppState,
    project_dir: &Path,
    options: TranscribeMediaOptions<'_>,
    turn_context: Option<&TurnSnapshotContext>,
) -> Result<TranscribeMediaResponse, DaemonError> {
    validate_identifier(options.composition_id, "composition_id")?;
    validate_bcp47_language_tag(options.language)?;

    let model_path = validate_model_path(options.model_path)?;

    match (options.media_id, options.source_path) {
        (None, None) => {
            return Err(DaemonError::InvalidMediaToolRequest {
                reason: "either media_id or source_path must be provided",
            });
        }
        (Some(_), Some(_)) => {
            return Err(DaemonError::InvalidMediaToolRequest {
                reason: "provide either media_id or source_path, not both",
            });
        }
        (Some(mid), None) => validate_identifier(mid, "media_id")?,
        (None, Some(_)) => {}
    }

    let validated_source_path: Option<PathBuf> = match options.source_path {
        Some(raw) => {
            if raw.trim().is_empty() || raw.contains('\0') {
                return Err(DaemonError::InvalidMediaToolRequest {
                    reason: "source_path must be a non-empty valid path",
                });
            }
            let path = PathBuf::from(raw);
            validate_no_traversal(&path)?;
            if !path.is_absolute() {
                return Err(DaemonError::InvalidMediaToolRequest {
                    reason: "source_path must be an absolute path",
                });
            }
            let sym_meta = fs::symlink_metadata(&path).map_err(|source| DaemonError::Io {
                path: path.clone(),
                source,
            })?;
            if sym_meta.file_type().is_symlink() {
                return Err(DaemonError::Doc(DocError::PathTraversal { path }));
            }
            if !sym_meta.is_file() {
                return Err(DaemonError::NotAFile { path });
            }
            Some(fs::canonicalize(&path).map_err(|source| DaemonError::Io { path, source })?)
        }
        None => None,
    };

    let raw_dir = project_dir.to_string_lossy();
    let (canonical_dir, session_lock) = state.get_or_open_session(&raw_dir).await?;
    let cfg_dir = match options.config_dir_override {
        Some(raw) => state.resolve_effective_config_dir(Some(raw))?,
        None => {
            state
                .resolve_project_plugin_config_dir(&canonical_dir)
                .await?
        }
    };

    let tool_id = options.tool_id.unwrap_or(BUILTIN_WHISPER_TOOL_ID);
    validate_identifier(tool_id, "tool_id")?;

    let registry = state
        .get_or_load_plugins(&cfg_dir, Some(&canonical_dir))
        .await?;
    let resolved_tool =
        registry
            .media_tool(tool_id)
            .cloned()
            .ok_or_else(|| PluginError::ToolNotFound {
                tool_id: tool_id.to_string(),
            })?;
    match resolved_tool.tool.kind {
        MediaToolKind::Transcribe => {}
        MediaToolKind::ImageGen
        | MediaToolKind::MatteSegment
        | MediaToolKind::AudioSynth
        | MediaToolKind::VideoGen
        | MediaToolKind::InpaintEdit => {
            return Err(DaemonError::InvalidMediaToolRequest {
                reason: "selected media tool is not a transcription tool",
            });
        }
    }
    let effective_sub = match resolved_tool.tool.effective_backend() {
        zonda_plugin::MediaToolBackend::Subprocess(cfg) => cfg,
        zonda_plugin::MediaToolBackend::HttpAsync(_) => {
            return Err(DaemonError::InvalidMediaToolRequest {
                reason: "synchronous transcription requires a Subprocess Media Tool; use start_media_job for HttpAsync backends",
            });
        }
    };

    let transcript_id = match options.transcript_id {
        Some(explicit) => {
            validate_identifier(explicit, "transcript_id")?;
            explicit.to_string()
        }
        None => generate_default_transcript_id(options.language),
    };
    let track_id = match options.track_id {
        Some(explicit) => {
            validate_identifier(explicit, "track_id")?;
            explicit.to_string()
        }
        None => format!("captions-{transcript_id}"),
    };
    let track_name = match options.track_name {
        Some(explicit) => {
            validate_label(explicit, "track_name")?;
            explicit.to_string()
        }
        None => format!("Captions ({})", options.language),
    };

    // Short-locked pre-flight: verify timed composition, target IDs, and read-only source path.
    let source_media_path: PathBuf = {
        let mut session = session_lock.lock().await;
        state.reload_session_and_notify(&canonical_dir, &mut session)?;
        let project = session.engine.project();

        let comp = project
            .compositions
            .get(options.composition_id)
            .ok_or_else(|| EngineError::NotFound {
                kind: "composition",
                id: options.composition_id.to_string(),
            })?;
        let timeline = match &comp.body {
            CompositionKind::Timed { timeline } => timeline,
            CompositionKind::Static { pages: _ } => {
                return Err(DaemonError::InvalidMediaToolRequest {
                    reason: "transcription requires a timed composition",
                });
            }
        };

        if project.transcripts.contains_key(&transcript_id) {
            return Err(DaemonError::Engine(EngineError::DuplicateId {
                kind: "transcript",
                id: transcript_id,
            }));
        }
        if timeline.tracks.iter().any(|t| t.id == track_id) {
            return Err(DaemonError::Engine(EngineError::DuplicateId {
                kind: "track",
                id: track_id,
            }));
        }

        if let Some(mid) = options.media_id {
            let media = project
                .media
                .get(mid)
                .ok_or_else(|| EngineError::NotFound {
                    kind: "smart_media",
                    id: mid.to_string(),
                })?;
            resolve_smart_media_path(&canonical_dir, media)?
        } else if let Some(path) = validated_source_path {
            path
        } else {
            return Err(DaemonError::InvalidMediaToolRequest {
                reason: "either media_id or source_path must be provided",
            });
        }
    };

    // Extract read-only 16kHz mono PCM16 WAV into `<project>/.zonda/cache/audio/` (RAII cleaned up).
    let temp_wav = allocate_temp_audio_wav_path(&canonical_dir, &source_media_path)?;
    let extract_src = source_media_path.clone();
    let extract_dst = temp_wav.path().to_path_buf();
    let _extract_report =
        tokio::task::spawn_blocking(move || extract_audio_to_wav(&extract_src, &extract_dst))
            .await
            .map_err(|err| DaemonError::Transport {
                reason: format!("audio extraction task failed: {err}"),
            })?
            .map_err(DaemonError::Media)?;

    // Execute external Whisper binary directly via OS argv (no shell), bounded timeout & stdout.
    let secret_store = if effective_sub.env.is_empty() {
        None
    } else {
        Some(UserSecretStore::load_from_config_dir(&cfg_dir)?)
    };
    let stdout_bytes = run_media_tool_subprocess_with_secrets(
        &resolved_tool.tool,
        temp_wav.path(),
        options.language,
        model_path.as_deref(),
        secret_store.as_ref(),
    )
    .await?;
    drop(temp_wav);

    // Parse bounded JSON output into exact `zonda-time` ticks.
    let transcript_doc = parse_whisper_output_bytes(
        &stdout_bytes,
        effective_sub.max_output_bytes,
        options.language,
        &transcript_id,
        options.media_id,
    )?;
    let clip_count = transcript_doc.words.len();

    // Commit atomically inside the project session lock; roll back new transcript file on failure.
    let mut session = session_lock.lock().await;
    state.reload_session_and_notify(&canonical_dir, &mut session)?;

    let (canvas_width, canvas_height, timeline_duration) = {
        let project = session.engine.project();
        let comp = project
            .compositions
            .get(options.composition_id)
            .ok_or_else(|| EngineError::NotFound {
                kind: "composition",
                id: options.composition_id.to_string(),
            })?;
        let timeline = match &comp.body {
            CompositionKind::Timed { timeline } => timeline,
            CompositionKind::Static { pages: _ } => {
                return Err(DaemonError::InvalidMediaToolRequest {
                    reason: "transcription requires a timed composition",
                });
            }
        };
        if project.transcripts.contains_key(&transcript_id) {
            return Err(DaemonError::Engine(EngineError::DuplicateId {
                kind: "transcript",
                id: transcript_id,
            }));
        }
        if timeline.tracks.iter().any(|t| t.id == track_id) {
            return Err(DaemonError::Engine(EngineError::DuplicateId {
                kind: "track",
                id: track_id,
            }));
        }
        (timeline.width, timeline.height, timeline.duration)
    };

    if transcript_doc.duration() > timeline_duration {
        return Err(DaemonError::InvalidMediaToolRequest {
            reason: "transcript word timestamps exceed composition timeline duration",
        });
    }

    let expected_rel_path = format!("assets/transcripts/{transcript_id}.json");
    let existed_before = resolve_project_asset_path(&canonical_dir, &expected_rel_path).is_ok();
    let transcript_asset = save_transcript_asset(&canonical_dir, &transcript_doc, None)?;

    let layout = CaptionLayoutOptions {
        track_id: track_id.clone(),
        track_name,
        clip_id_prefix: format!("cap-{transcript_id}"),
        canvas_width,
        canvas_height,
        timeline_offset: Ticks::ZERO,
    };
    let tx = match build_transcript_caption_transaction(
        options.composition_id,
        &transcript_asset,
        &transcript_doc,
        &layout,
    ) {
        Ok(tx) => tx,
        Err(err) => {
            rollback_new_transcript_file(
                &canonical_dir,
                &transcript_asset.asset_path,
                existed_before,
            );
            return Err(DaemonError::Plugin(err));
        }
    };

    let diff = match commit_with_turn_context(state, &canonical_dir, &mut session, tx, turn_context)
        .await
    {
        Ok(diff) => diff,
        Err(err) => {
            rollback_new_transcript_file(
                &canonical_dir,
                &transcript_asset.asset_path,
                existed_before,
            );
            return Err(err);
        }
    };
    let project_dir = canonical_dir.to_string_lossy().into_owned();
    let base_revision = diff.base_revision;
    let revision = diff.revision;
    drop(session);

    Ok(TranscribeMediaResponse {
        project_dir,
        transcript: transcript_asset,
        track_id,
        clip_count,
        base_revision,
        revision,
        diff,
    })
}

/// Transcribes media via MCP and serializes the standard response payload.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn transcribe_media_tool(
    state: &AppState,
    canonical_dir: &Path,
    composition_id: &str,
    media_id: Option<&str>,
    source_path: Option<&str>,
    language: &str,
    tool_id: Option<&str>,
    model_path: Option<&str>,
    turn_context: Option<&TurnSnapshotContext>,
) -> Result<Value, DaemonError> {
    let response = transcribe_media_response(
        state,
        canonical_dir,
        TranscribeMediaOptions {
            composition_id,
            media_id,
            source_path,
            language,
            tool_id,
            model_path,
            transcript_id: None,
            track_id: None,
            track_name: None,
            config_dir_override: None,
        },
        turn_context,
    )
    .await?;
    serialize_response(&response)
}

/// Starts a tracked asynchronous Export Job into `<project>/exports/`.
pub(crate) async fn export_start_tool(
    state: &AppState,
    canonical_dir: &Path,
    deliverable_id: &str,
    format: Option<&str>,
    output_name: Option<&str>,
) -> Result<Value, DaemonError> {
    validate_identifier(deliverable_id, "deliverable_id")?;
    let format = match format {
        Some(raw) => Some(parse_export_format(raw)?),
        None => None,
    };
    if let Some(raw_name) = output_name {
        validate_export_output_name(raw_name)?;
    }

    let raw_dir = canonical_dir.to_string_lossy();
    let (canonical_dir, session_lock) = state.get_or_open_session(&raw_dir).await?;
    let project = {
        let mut session = session_lock.lock().await;
        state.reload_session_and_notify(&canonical_dir, &mut session)?;
        session.engine.project().clone()
    };
    let project_dir = canonical_dir.to_string_lossy().into_owned();
    let req = ExportStartRequest {
        project_dir,
        deliverable_id: deliverable_id.to_string(),
        format,
        output_name: output_name.map(str::to_string),
    };
    let response = state.exports.start_export(
        canonical_dir,
        project,
        &req,
        Arc::clone(&state.offscreen_gpu),
        state.ws_tx.clone(),
    )?;
    serialize_response(&response)
}

/// Gets one tracked Export Job or lists all tracked Export Jobs for the Project.
pub(crate) async fn export_status_tool(
    state: &AppState,
    canonical_dir: &Path,
    job_id: Option<&str>,
) -> Result<Value, DaemonError> {
    let raw_dir = canonical_dir.to_string_lossy();
    let (canonical_dir, _session_lock) = state.get_or_open_session(&raw_dir).await?;
    match job_id {
        Some(job_id) => {
            validate_export_job_id(job_id)?;
            let response = state.exports.get_export(&canonical_dir, job_id)?;
            serialize_response(&response)
        }
        None => {
            let response = state.exports.list_exports(&canonical_dir);
            serialize_response(&response)
        }
    }
}

/// Cancels a tracked Export Job for the Project.
pub(crate) async fn export_cancel_tool(
    state: &AppState,
    canonical_dir: &Path,
    job_id: &str,
) -> Result<Value, DaemonError> {
    let raw_dir = canonical_dir.to_string_lossy();
    let (canonical_dir, _session_lock) = state.get_or_open_session(&raw_dir).await?;
    validate_export_job_id(job_id)?;
    let response = state
        .exports
        .cancel_export(&canonical_dir, job_id, &state.ws_tx)?;
    serialize_response(&response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_export_format_accepts_supported_formats_case_insensitively() {
        assert_eq!(parse_export_format("png").ok(), Some(ExportFormat::Png));
        assert_eq!(parse_export_format(" JPG ").ok(), Some(ExportFormat::Jpg));
        assert_eq!(parse_export_format("WebP").ok(), Some(ExportFormat::Webp));
        assert_eq!(parse_export_format("pdf").ok(), Some(ExportFormat::Pdf));
        assert_eq!(parse_export_format("mp4").ok(), Some(ExportFormat::Mp4));
        assert!(parse_export_format("gif").is_err());
        assert!(parse_export_format("").is_err());
    }

    #[test]
    fn export_output_name_validation_rejects_traversal_absolute_and_hidden() {
        assert!(validate_export_output_name("hero.png").is_ok());
        assert!(validate_export_output_name("social/instagram-story.png").is_ok());
        for bad in [
            "",
            "   ",
            "../escape.png",
            "a/../../escape.png",
            "/absolute.png",
            "a\\b.png",
            ".hidden.png",
            "dir/.hidden/file.png",
            "a//b.png",
            "nul\0.png",
        ] {
            assert!(
                validate_export_output_name(bad).is_err(),
                "expected output_name `{bad}` to be rejected"
            );
        }
        let too_long = format!("{}.png", "a".repeat(MAX_EXPORT_OUTPUT_NAME_BYTES));
        assert!(validate_export_output_name(&too_long).is_err());
    }

    #[test]
    fn export_job_id_validation_rejects_empty_separators_and_traversal() {
        assert!(validate_export_job_id("export-1").is_ok());
        for bad in ["", "   ", "job/1", "job\\1", "..", "job..1", "job\0"] {
            assert!(
                validate_export_job_id(bad).is_err(),
                "expected job_id `{bad}` to be rejected"
            );
        }
    }

    #[test]
    fn model_path_validation_rejects_relative_traversal_symlinks_and_non_regular_files() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let regular = tmp.path().join("ggml-base.bin");
        fs::write(&regular, b"model").expect("write model");

        assert_eq!(validate_model_path(None).ok(), Some(None));
        assert_eq!(
            validate_model_path(Some(&regular.to_string_lossy())).ok(),
            Some(Some(
                fs::canonicalize(&regular).expect("canonical model file")
            ))
        );
        // Nonexistent absolute paths remain valid (models may be provisioned outside the daemon).
        assert_eq!(
            validate_model_path(Some("/models/ggml-base.bin")).ok(),
            Some(Some(PathBuf::from("/models/ggml-base.bin")))
        );
        for bad in ["", "   ", "relative-model.bin", "--output-txt", "../escape.bin"] {
            assert!(
                validate_model_path(Some(bad)).is_err(),
                "expected model_path `{bad}` to be rejected"
            );
        }
        let dir = tmp.path().join("models-dir");
        fs::create_dir_all(&dir).expect("create model dir");
        assert!(
            validate_model_path(Some(&dir.to_string_lossy())).is_err(),
            "directory model_path must be rejected"
        );
        #[cfg(unix)]
        {
            let link = tmp.path().join("model-link.bin");
            std::os::unix::fs::symlink(&regular, &link).expect("create symlink");
            assert!(
                validate_model_path(Some(&link.to_string_lossy())).is_err(),
                "symlink model_path must be rejected"
            );
        }
    }
}
