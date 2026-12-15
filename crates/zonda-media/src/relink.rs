use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use zonda_doc::{
    ASSETS_DIR_NAME, DocError, MAX_COPY_IMPORT_BYTES, MediaKind, MediaStorage, MissingMedia,
    Project, SmartMedia, inspect_missing_media, probe_image_file, resolve_smart_media_path,
    sha256_file, validate_asset_file_name, validate_identifier, validate_no_traversal,
};
use zonda_time::Ticks;

use crate::audio::probe_audio;
use crate::decode::probe_video;
use crate::error::MediaError;
use crate::import::{
    ensure_canonical_assets_dir, is_known_image_magic, is_same_filesystem, path_to_utf8_string,
    stream_copy_into_assets, try_reflink_into_assets,
};

/// Maximum directory nesting depth scanned during search-directory Relink Missing Media.
pub const MAX_RELINK_SEARCH_DEPTH: usize = 8;

/// Maximum filesystem entries inspected during a single search-directory Relink Missing Media scan.
pub const MAX_RELINK_SEARCH_ENTRIES: usize = 4_096;

/// Options controlling Relink Missing Media validation and matching.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RelinkOptions {
    /// When `true`, require the candidate file's SHA-256 checksum to match `SmartMedia.sha256`.
    pub require_checksum_match: bool,
}

/// How a Relink Missing Media candidate was matched against the missing asset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelinkMatchKind {
    /// Explicit file path whose SHA-256 matched the prior `SmartMedia.sha256`.
    ExplicitSha256,
    /// Explicit file path with updated content (different SHA-256, matching `MediaKind`).
    ExplicitPath,
    /// Located in a search directory via exact SHA-256 checksum match (even if renamed).
    SearchSha256,
    /// Located in a search directory via matching filename and compatible `MediaKind`.
    SearchFilename,
}

/// Result of preparing a single relinked [`SmartMedia`] record without mutating the source file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelinkOutcome {
    pub media_id: String,
    pub previous_path: String,
    pub new_path: String,
    pub storage: MediaStorage,
    pub match_kind: RelinkMatchKind,
    pub checksum_matched: bool,
    pub media: SmartMedia,
}

/// Summary of one external [`MediaStorage::PathReference`] asset materialized into `<project>/assets/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConsolidateEntry {
    pub media_id: String,
    pub previous_path: String,
    pub new_path: String,
    pub storage: MediaStorage,
    pub size_bytes: u64,
    pub sha256: String,
    pub media: SmartMedia,
}

/// Output of [`consolidate_project_media`], including updated [`SmartMedia`] records and any newly
/// created files in `<project>/assets/` so callers can clean up if a Transaction commit fails.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsolidateReport {
    pub consolidated: Vec<ConsolidateEntry>,
    pub already_local_count: usize,
    pub created_asset_files: Vec<PathBuf>,
}

impl ConsolidateReport {
    /// Removes files newly created in `<project>/assets/` by this consolidate call (best-effort)
    /// without touching pre-existing assets or external source files.
    pub fn rollback_created_files(&self) {
        for path in &self.created_asset_files {
            let _ = fs::remove_file(path);
        }
    }
}

struct ProbedMedia {
    kind: MediaKind,
    width: u32,
    height: u32,
    duration: Option<Ticks>,
    size_bytes: u64,
    sha256: String,
}

/// Validates and re-probes `candidate_path` read-only without mutating it on disk, producing an
/// updated [`SmartMedia`] record suitable for committing via `Command::UpdateSmartMedia`.
///
/// Enforces:
/// - No `..` traversal or NUL bytes in `project_dir` or `candidate_path`.
/// - `candidate_path` is a regular, readable, non-symlink file.
/// - Supported media container/header matching `existing.kind`.
/// - Optional exact SHA-256 verification when `options.require_checksum_match` is `true`.
pub fn relink_smart_media(
    project_dir: &Path,
    existing: &SmartMedia,
    candidate_path: &Path,
    options: RelinkOptions,
) -> Result<RelinkOutcome, MediaError> {
    validate_no_traversal(project_dir)?;
    validate_no_traversal(candidate_path)?;
    existing.validate()?;

    let canonical_project = fs::canonicalize(project_dir).map_err(|source| MediaError::Io {
        path: project_dir.to_path_buf(),
        source,
    })?;
    if !canonical_project.is_dir() {
        return Err(MediaError::Doc(DocError::NotADirectory {
            path: canonical_project,
        }));
    }

    let sym_meta = fs::symlink_metadata(candidate_path).map_err(|source| MediaError::Io {
        path: candidate_path.to_path_buf(),
        source,
    })?;
    if sym_meta.file_type().is_symlink() {
        return Err(MediaError::Doc(DocError::PathTraversal {
            path: candidate_path.to_path_buf(),
        }));
    }
    if !sym_meta.is_file() {
        return Err(MediaError::OpenFailed {
            path: candidate_path.to_path_buf(),
            message: "relink candidate must be a regular file".to_string(),
        });
    }
    if sym_meta.len() == 0 {
        return Err(MediaError::OpenFailed {
            path: candidate_path.to_path_buf(),
            message: "relink candidate file is empty".to_string(),
        });
    }

    let canonical_candidate =
        fs::canonicalize(candidate_path).map_err(|source| MediaError::Io {
            path: candidate_path.to_path_buf(),
            source,
        })?;
    let canon_lstat =
        fs::symlink_metadata(&canonical_candidate).map_err(|source| MediaError::Io {
            path: canonical_candidate.clone(),
            source,
        })?;
    if canon_lstat.file_type().is_symlink() {
        return Err(MediaError::Doc(DocError::PathTraversal {
            path: canonical_candidate,
        }));
    }
    if !canon_lstat.is_file() {
        return Err(MediaError::OpenFailed {
            path: canonical_candidate,
            message: "relink candidate must resolve to a regular file".to_string(),
        });
    }

    let probed = probe_media_read_only(&canonical_candidate)?;
    if probed.kind != existing.kind {
        return Err(MediaError::KindMismatch {
            media_id: existing.id.clone(),
            expected: existing.kind,
            found: probed.kind,
        });
    }

    let checksum_matched = probed.sha256 == existing.sha256;
    if options.require_checksum_match && !checksum_matched {
        return Err(MediaError::ChecksumMismatch {
            media_id: existing.id.clone(),
            expected: existing.sha256.clone(),
            actual: probed.sha256,
        });
    }

    let (storage, asset_path) =
        determine_relinked_storage(&canonical_project, &canonical_candidate, existing)?;

    let updated = SmartMedia {
        id: existing.id.clone(),
        kind: probed.kind,
        storage,
        asset_path: asset_path.clone(),
        sha256: probed.sha256,
        size_bytes: probed.size_bytes,
        width: probed.width,
        height: probed.height,
        duration: probed.duration,
    };
    updated.validate()?;

    let match_kind = if checksum_matched {
        RelinkMatchKind::ExplicitSha256
    } else {
        RelinkMatchKind::ExplicitPath
    };

    Ok(RelinkOutcome {
        media_id: existing.id.clone(),
        previous_path: existing.asset_path.clone(),
        new_path: asset_path,
        storage,
        match_kind,
        checksum_matched,
        media: updated,
    })
}

/// Scans `search_dir` (strictly bounded by [`MAX_RELINK_SEARCH_DEPTH`] and
/// [`MAX_RELINK_SEARCH_ENTRIES`], never following symlinks) to locate a relocated file for
/// `missing`.
///
/// Priority:
/// 1. Exact byte-size + SHA-256 checksum match (`RelinkMatchKind::SearchSha256`), even if renamed.
/// 2. Matching filename + compatible probed [`MediaKind`] (`RelinkMatchKind::SearchFilename`),
///    when `options.require_checksum_match` is `false`.
pub fn find_relink_candidate(
    search_dir: &Path,
    missing: &MissingMedia,
    options: RelinkOptions,
) -> Result<Option<(PathBuf, RelinkMatchKind)>, MediaError> {
    validate_no_traversal(search_dir)?;
    let root_lstat = fs::symlink_metadata(search_dir).map_err(|source| MediaError::Io {
        path: search_dir.to_path_buf(),
        source,
    })?;
    if root_lstat.file_type().is_symlink() {
        return Err(MediaError::Doc(DocError::PathTraversal {
            path: search_dir.to_path_buf(),
        }));
    }
    if !root_lstat.is_dir() {
        return Err(MediaError::Doc(DocError::NotADirectory {
            path: search_dir.to_path_buf(),
        }));
    }

    let canonical_root = fs::canonicalize(search_dir).map_err(|source| MediaError::Io {
        path: search_dir.to_path_buf(),
        source,
    })?;

    let expected_name = extract_expected_file_name(&missing.expected_path);
    let mut stack: Vec<(PathBuf, usize)> = vec![(canonical_root.clone(), 0)];
    let mut visited: usize = 0;
    let mut filename_candidates: Vec<PathBuf> = Vec::new();

    while let Some((dir, depth)) = stack.pop() {
        let Ok(read_dir) = fs::read_dir(&dir) else {
            continue;
        };
        let mut children: Vec<PathBuf> = read_dir
            .filter_map(|entry| entry.ok().map(|e| e.path()))
            .collect();
        children.sort();

        let mut subdirs: Vec<PathBuf> = Vec::new();
        for child in children {
            if visited >= MAX_RELINK_SEARCH_ENTRIES {
                break;
            }
            visited = visited.saturating_add(1);

            let Ok(lstat) = fs::symlink_metadata(&child) else {
                continue;
            };
            if lstat.file_type().is_symlink() {
                continue;
            }
            let Ok(canonical_child) = fs::canonicalize(&child) else {
                continue;
            };
            if !canonical_child.starts_with(&canonical_root) {
                continue;
            }

            if lstat.is_dir() {
                if depth < MAX_RELINK_SEARCH_DEPTH {
                    subdirs.push(canonical_child);
                }
                continue;
            }
            if !lstat.is_file() || lstat.len() == 0 {
                continue;
            }

            if lstat.len() == missing.last_known_size_bytes
                && let Ok(hash) = sha256_file(&canonical_child)
                && hash == missing.last_known_sha256
                && let Ok(probed) = probe_media_read_only(&canonical_child)
                && probed.kind == missing.kind
            {
                return Ok(Some((canonical_child, RelinkMatchKind::SearchSha256)));
            }

            if !options.require_checksum_match
                && let Some(target_name) = expected_name
                && canonical_child.file_name().and_then(|n| n.to_str()) == Some(target_name)
            {
                filename_candidates.push(canonical_child);
            }
        }

        // Push subdirectories in reverse sorted order so DFS pops them in sorted order.
        for subdir in subdirs.into_iter().rev() {
            stack.push((subdir, depth.saturating_add(1)));
        }
    }

    if !options.require_checksum_match {
        for candidate in filename_candidates {
            if let Ok(probed) = probe_media_read_only(&candidate)
                && probed.kind == missing.kind
            {
                return Ok(Some((candidate, RelinkMatchKind::SearchFilename)));
            }
        }
    }

    Ok(None)
}

/// Scans `search_dir` to relink missing [`SmartMedia`] entries in `project` (either a specific
/// `media_id_filter` or all missing media) without mutating any source files on disk.
pub fn relink_missing_media_from_dir(
    project_dir: &Path,
    project: &Project,
    search_dir: &Path,
    media_id_filter: Option<&str>,
    options: RelinkOptions,
) -> Result<Vec<RelinkOutcome>, MediaError> {
    validate_no_traversal(project_dir)?;
    validate_no_traversal(search_dir)?;
    if let Some(id) = media_id_filter {
        validate_identifier(id, "media.id")?;
        if !project.media.contains_key(id) {
            return Err(MediaError::MediaNotFound {
                media_id: id.to_string(),
            });
        }
    }

    let missing_list = inspect_missing_media(project_dir, project)?;
    let targets: Vec<MissingMedia> = match media_id_filter {
        Some(target_id) => missing_list
            .into_iter()
            .filter(|m| m.media_id == target_id)
            .collect(),
        None => missing_list,
    };

    let mut outcomes = Vec::new();
    for diag in &targets {
        let Some(existing) = project.media.get(&diag.media_id) else {
            continue;
        };
        let found = find_relink_candidate(search_dir, diag, options)?;
        match found {
            Some((candidate_path, match_kind)) => {
                let mut outcome =
                    relink_smart_media(project_dir, existing, &candidate_path, options)?;
                outcome.match_kind = match_kind;
                outcomes.push(outcome);
            }
            None => {
                if media_id_filter.is_some() {
                    return Err(MediaError::RelinkCandidateNotFound {
                        media_id: diag.media_id.clone(),
                        search_dir: search_dir.to_path_buf(),
                    });
                }
            }
        }
    }

    Ok(outcomes)
}

/// Non-destructively materializes external [`MediaStorage::PathReference`] assets into
/// `<project>/assets/` so the Project becomes self-contained and portable:
///
/// - Assets `<= 25 MiB`: atomic stream-copy into `<project>/assets/` (`MediaStorage::CopiedAsset`).
/// - Assets `> 25 MiB`: attempts zero-byte OS CoW reflink (`FICLONE`/`clonefile`) on the same
///   filesystem (`MediaStorage::ReflinkedAsset`), falling back to a full atomic stream-copy
///   (`MediaStorage::CopiedAsset`) when reflinks are unsupported or cross-device.
/// - NEVER creates hardlinks or symlinks and NEVER mutates original source files.
/// - Pre-validates all target `PathReference` sources before writing any files into `assets/`.
pub fn consolidate_project_media(
    project_dir: &Path,
    project: &Project,
    media_ids: &[String],
) -> Result<ConsolidateReport, MediaError> {
    validate_no_traversal(project_dir)?;
    let canonical_project = fs::canonicalize(project_dir).map_err(|source| MediaError::Io {
        path: project_dir.to_path_buf(),
        source,
    })?;
    if !canonical_project.is_dir() {
        return Err(MediaError::Doc(DocError::NotADirectory {
            path: canonical_project,
        }));
    }

    let filter: Option<BTreeSet<&str>> = if media_ids.is_empty() {
        None
    } else {
        let mut set = BTreeSet::new();
        for id in media_ids {
            validate_identifier(id, "media.id")?;
            if !project.media.contains_key(id.as_str()) {
                return Err(MediaError::MediaNotFound {
                    media_id: id.clone(),
                });
            }
            let _ = set.insert(id.as_str());
        }
        Some(set)
    };

    let mut targets: Vec<&SmartMedia> = Vec::new();
    let mut already_local_count: usize = 0;
    for media in project.media.values() {
        if let Some(ref allowed) = filter
            && !allowed.contains(media.id.as_str())
        {
            continue;
        }
        match media.storage {
            MediaStorage::CopiedAsset | MediaStorage::ReflinkedAsset => {
                already_local_count = already_local_count.saturating_add(1);
            }
            MediaStorage::PathReference => {
                targets.push(media);
            }
        }
    }

    if targets.is_empty() {
        return Ok(ConsolidateReport {
            consolidated: Vec::new(),
            already_local_count,
            created_asset_files: Vec::new(),
        });
    }

    // Pre-validate every targeted external source BEFORE touching `<project>/assets/`.
    struct ValidatedSource<'a> {
        media: &'a SmartMedia,
        canonical_source: PathBuf,
        requested_name: String,
        size_bytes: u64,
        sha256: String,
    }

    let mut validated: Vec<ValidatedSource<'_>> = Vec::with_capacity(targets.len());
    for media in targets {
        let canonical_source = match resolve_smart_media_path(&canonical_project, media) {
            Ok(path) => path,
            Err(DocError::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => {
                return Err(MediaError::MissingSource {
                    media_id: media.id.clone(),
                    expected_path: media.asset_path.clone(),
                });
            }
            Err(err) => return Err(MediaError::Doc(err)),
        };

        // Open read-only to verify readability and size without mutating the source file.
        let src_file = File::open(&canonical_source).map_err(|source| {
            if source.kind() == std::io::ErrorKind::NotFound {
                MediaError::MissingSource {
                    media_id: media.id.clone(),
                    expected_path: media.asset_path.clone(),
                }
            } else {
                MediaError::Io {
                    path: canonical_source.clone(),
                    source,
                }
            }
        })?;
        let meta = src_file.metadata().map_err(|source| MediaError::Io {
            path: canonical_source.clone(),
            source,
        })?;
        drop(src_file);
        if !meta.is_file() {
            return Err(MediaError::OpenFailed {
                path: canonical_source,
                message: "consolidate source must be a regular file".to_string(),
            });
        }
        let size_bytes = meta.len();
        if size_bytes == 0 {
            return Err(MediaError::OpenFailed {
                path: canonical_source,
                message: "consolidate source file is empty".to_string(),
            });
        }

        let inferred_name = canonical_source
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or(DocError::InvalidField {
                field: "asset_file_name",
                reason: "source path must end with a valid UTF-8 file name",
            })?;
        let requested_name = validate_asset_file_name(inferred_name)?;
        let sha256 = sha256_file(&canonical_source)?;
        if sha256 != media.sha256 {
            return Err(MediaError::ChecksumMismatch {
                media_id: media.id.clone(),
                expected: media.sha256.clone(),
                actual: sha256,
            });
        }

        validated.push(ValidatedSource {
            media,
            canonical_source,
            requested_name,
            size_bytes,
            sha256,
        });
    }

    let canonical_assets = ensure_canonical_assets_dir(&canonical_project)?;
    let mut created_asset_files: Vec<PathBuf> = Vec::new();
    let mut consolidated: Vec<ConsolidateEntry> = Vec::with_capacity(validated.len());

    let materialize_result: Result<(), MediaError> = (|| {
        for item in validated {
            let (storage, final_name, created) = if item.size_bytes <= MAX_COPY_IMPORT_BYTES {
                let (name, created) = stream_copy_into_assets(
                    &canonical_assets,
                    &item.canonical_source,
                    &item.requested_name,
                    false,
                    &item.sha256,
                )?;
                (MediaStorage::CopiedAsset, name, created)
            } else if is_same_filesystem(&item.canonical_source, &canonical_assets) {
                match try_reflink_into_assets(
                    &canonical_assets,
                    &item.canonical_source,
                    &item.requested_name,
                    false,
                    &item.sha256,
                )? {
                    Some((name, created)) => (MediaStorage::ReflinkedAsset, name, created),
                    None => {
                        let (name, created) = stream_copy_into_assets(
                            &canonical_assets,
                            &item.canonical_source,
                            &item.requested_name,
                            false,
                            &item.sha256,
                        )?;
                        (MediaStorage::CopiedAsset, name, created)
                    }
                }
            } else {
                let (name, created) = stream_copy_into_assets(
                    &canonical_assets,
                    &item.canonical_source,
                    &item.requested_name,
                    false,
                    &item.sha256,
                )?;
                (MediaStorage::CopiedAsset, name, created)
            };

            if created {
                created_asset_files.push(canonical_assets.join(&final_name));
            }

            let new_rel_path = format!("{ASSETS_DIR_NAME}/{final_name}");
            let updated_media = SmartMedia {
                id: item.media.id.clone(),
                kind: item.media.kind,
                storage,
                asset_path: new_rel_path.clone(),
                sha256: item.sha256.clone(),
                size_bytes: item.size_bytes,
                width: item.media.width,
                height: item.media.height,
                duration: item.media.duration,
            };
            updated_media.validate()?;

            consolidated.push(ConsolidateEntry {
                media_id: item.media.id.clone(),
                previous_path: item.media.asset_path.clone(),
                new_path: new_rel_path,
                storage,
                size_bytes: item.size_bytes,
                sha256: item.sha256,
                media: updated_media,
            });
        }
        Ok(())
    })();

    if let Err(err) = materialize_result {
        for path in &created_asset_files {
            let _ = fs::remove_file(path);
        }
        return Err(err);
    }

    Ok(ConsolidateReport {
        consolidated,
        already_local_count,
        created_asset_files,
    })
}

fn probe_media_read_only(canonical_path: &Path) -> Result<ProbedMedia, MediaError> {
    let mut header_file = File::open(canonical_path).map_err(|source| MediaError::Io {
        path: canonical_path.to_path_buf(),
        source,
    })?;
    let meta = header_file.metadata().map_err(|source| MediaError::Io {
        path: canonical_path.to_path_buf(),
        source,
    })?;
    if !meta.is_file() {
        return Err(MediaError::OpenFailed {
            path: canonical_path.to_path_buf(),
            message: "media file must be a regular file".to_string(),
        });
    }
    let size_bytes = meta.len();
    if size_bytes == 0 {
        return Err(MediaError::OpenFailed {
            path: canonical_path.to_path_buf(),
            message: "media file is empty".to_string(),
        });
    }

    let mut magic = [0u8; 16];
    let magic_len = header_file.read(&mut magic).map_err(|source| MediaError::Io {
        path: canonical_path.to_path_buf(),
        source,
    })?;
    drop(header_file);

    if is_known_image_magic(magic.get(..magic_len).unwrap_or(&[])) {
        let (width, height, img_size, sha256) = probe_image_file(canonical_path)?;
        return Ok(ProbedMedia {
            kind: MediaKind::Image,
            width,
            height,
            duration: None,
            size_bytes: img_size,
            sha256,
        });
    }

    let (kind, width, height, duration) = match probe_video(canonical_path) {
        Ok(probe) => {
            let duration = if probe.duration > Ticks::ZERO {
                Some(probe.duration)
            } else if probe.frame_count > 0 {
                i64::try_from(probe.frame_count)
                    .ok()
                    .and_then(|frames| probe.frame_rate.frame_to_ticks(frames).ok())
                    .filter(|dur| *dur > Ticks::ZERO)
            } else {
                None
            };
            (MediaKind::Video, probe.width, probe.height, duration)
        }
        Err(MediaError::NoVideoStream { .. }) => {
            let audio_probe = probe_audio(canonical_path)?;
            let duration = if audio_probe.duration > Ticks::ZERO {
                Some(audio_probe.duration)
            } else {
                None
            };
            (MediaKind::Audio, 0, 0, duration)
        }
        Err(err) => return Err(err),
    };

    let sha256 = sha256_file(canonical_path)?;
    Ok(ProbedMedia {
        kind,
        width,
        height,
        duration,
        size_bytes,
        sha256,
    })
}

fn determine_relinked_storage(
    canonical_project: &Path,
    canonical_candidate: &Path,
    existing: &SmartMedia,
) -> Result<(MediaStorage, String), MediaError> {
    let assets_dir = canonical_project.join(ASSETS_DIR_NAME);
    if let Ok(lstat) = fs::symlink_metadata(&assets_dir)
        && !lstat.file_type().is_symlink()
        && lstat.is_dir()
        && let Ok(canonical_assets) = fs::canonicalize(&assets_dir)
        && let Ok(rel_under_assets) = canonical_candidate.strip_prefix(&canonical_assets)
    {
        let mut segments = Vec::new();
        let mut valid_rel = true;
        for comp in rel_under_assets.components() {
            match comp {
                Component::Normal(seg) => {
                    if let Some(s) = seg.to_str() {
                        segments.push(s);
                    } else {
                        valid_rel = false;
                        break;
                    }
                }
                _ => {
                    valid_rel = false;
                    break;
                }
            }
        }
        if valid_rel && !segments.is_empty() {
            let rel_posix = format!("{ASSETS_DIR_NAME}/{}", segments.join("/"));
            let storage = match existing.storage {
                MediaStorage::ReflinkedAsset if existing.asset_path == rel_posix => {
                    MediaStorage::ReflinkedAsset
                }
                MediaStorage::CopiedAsset
                | MediaStorage::ReflinkedAsset
                | MediaStorage::PathReference => MediaStorage::CopiedAsset,
            };
            return Ok((storage, rel_posix));
        }
    }

    Ok((
        MediaStorage::PathReference,
        path_to_utf8_string(canonical_candidate)?,
    ))
}

fn extract_expected_file_name(expected_path: &str) -> Option<&str> {
    expected_path
        .rsplit(['/', '\\'])
        .next()
        .filter(|seg| !seg.is_empty() && *seg != "." && *seg != "..")
}
