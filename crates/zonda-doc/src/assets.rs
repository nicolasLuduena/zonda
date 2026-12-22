//! Puts files into `<project>/assets/`.

use std::fs::{self, File, OpenOptions};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::document::{MediaKind, MediaStorage, SmartMedia, validate_identifier};
use crate::error::DocError;
use crate::media::{ASSETS_DIR_NAME, probe_image_file, sha256_file, validate_asset_file_name};
use crate::paths::{validate_no_traversal, verify_existing_child_within_root};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Smart Media whose file is in place, but which no Project lists yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedFile {
    pub media: SmartMedia,
    /// Whether the import added the file to `<project>/assets/`. False when the same file was
    /// already there, and for a [`MediaStorage::PathReference`].
    pub created_asset: bool,
}

/// Copies a small, complete image (`<= 25 MiB`, not a symlink) into `<project>/assets/` without
/// mutating the source file on disk, returning the probed [`SmartMedia`] record.
pub fn import_image_copy(
    project_dir: &Path,
    source_path: &Path,
    media_id: &str,
    asset_file_name: Option<&str>,
) -> Result<SmartMedia, DocError> {
    import_image_file(project_dir, source_path, media_id, asset_file_name)
        .map(|imported| imported.media)
}

/// Like [`import_image_copy`], for a caller that has to take the file away again when it cannot add
/// the image to the Project.
pub fn import_image_file(
    project_dir: &Path,
    source_path: &Path,
    media_id: &str,
    asset_file_name: Option<&str>,
) -> Result<ImportedFile, DocError> {
    validate_no_traversal(project_dir)?;
    validate_no_traversal(source_path)?;
    validate_identifier(media_id, "media.id")?;
    let canonical_project = fs::canonicalize(project_dir).map_err(io_error(project_dir))?;
    if !canonical_project.is_dir() {
        return Err(DocError::NotADirectory {
            path: canonical_project,
        });
    }
    let requested_name = requested_asset_name(source_path, asset_file_name)?;
    let (width, height, size_bytes, sha256) = probe_image_file(source_path)?;
    let (final_name, created_asset) = copy_into_assets(
        &ensure_assets_dir(&canonical_project)?,
        source_path,
        &requested_name,
        asset_file_name.is_some(),
        &sha256,
    )?;
    let media = SmartMedia {
        id: media_id.to_string(),
        kind: MediaKind::Image,
        storage: MediaStorage::CopiedAsset,
        asset_path: format!("{ASSETS_DIR_NAME}/{final_name}"),
        sha256,
        size_bytes,
        width,
        height,
        duration: None,
    };
    checked_import(&canonical_project, media, created_asset)
}

/// Validates the media of a file that is in place, and removes the file again if it is invalid.
pub fn checked_import(
    canonical_project: &Path,
    media: SmartMedia,
    created_asset: bool,
) -> Result<ImportedFile, DocError> {
    if let Err(err) = media.validate() {
        if created_asset {
            let _ = fs::remove_file(canonical_project.join(&media.asset_path));
        }
        return Err(err);
    }
    Ok(ImportedFile {
        media,
        created_asset,
    })
}

/// The name an import asks for: an explicit one, or that of the source file.
pub fn requested_asset_name(
    source_path: &Path,
    explicit: Option<&str>,
) -> Result<String, DocError> {
    let name = match explicit {
        Some(explicit) => explicit,
        None => source_path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or(DocError::InvalidField {
                field: "asset_file_name",
                reason: "source path must end with a valid UTF-8 file name",
            })?,
    };
    validate_asset_file_name(name)
}

/// Returns the canonical `<project>/assets/`, and creates it if needed.
pub fn ensure_assets_dir(canonical_project: &Path) -> Result<PathBuf, DocError> {
    let candidate = canonical_project.join(ASSETS_DIR_NAME);
    reject_symlink_child(canonical_project, ASSETS_DIR_NAME)?;
    match fs::create_dir(&candidate) {
        Ok(()) => {}
        Err(err) if err.kind() == ErrorKind::AlreadyExists => {}
        Err(source) => return Err(io_error(&candidate)(source)),
    }
    match verify_existing_child_within_root(canonical_project, ASSETS_DIR_NAME)? {
        Some(existing) if existing.is_dir() => Ok(existing),
        _ => Err(DocError::NotADirectory { path: candidate }),
    }
}

/// Copies a file into `canonical_assets`. Returns its name there, and whether the file is new.
pub fn copy_into_assets(
    canonical_assets: &Path,
    source_path: &Path,
    requested_name: &str,
    explicit_name: bool,
    sha256: &str,
) -> Result<(String, bool), DocError> {
    place_in_assets(
        canonical_assets,
        requested_name,
        explicit_name,
        sha256,
        |staged| {
            let copy = || -> Result<(), std::io::Error> {
                let mut source = File::open(source_path)?;
                let mut target = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(staged)?;
                std::io::copy(&mut source, &mut target)?;
                target.sync_all()
            };
            copy().map_err(io_error(staged))
        },
    )
}

/// Puts the file that `stage` writes to the path it gets into `canonical_assets`, without replacing
/// another file. The name is `requested_name`, or a similar one when that is taken and
/// `explicit_name` is false. Returns the name, and whether the file is new: `stage` is not called
/// when a file with this checksum is there already.
pub fn place_in_assets<E: From<DocError>>(
    canonical_assets: &Path,
    requested_name: &str,
    explicit_name: bool,
    sha256: &str,
    stage: impl FnOnce(&Path) -> Result<(), E>,
) -> Result<(String, bool), E> {
    let (target_name, is_there) =
        resolve_asset_name(canonical_assets, requested_name, explicit_name, sha256)?;
    if is_there {
        return Ok((target_name, false));
    }
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let staged = canonical_assets.join(format!(".{target_name}.tmp.{}.{seq}", std::process::id()));
    let placed = stage(&staged).and_then(|()| {
        if sha256_file(&staged)? != sha256 {
            return Err(E::from(DocError::SourceChanged {
                name: requested_name.to_string(),
            }));
        }
        Ok(publish_staged_file(
            canonical_assets,
            &staged,
            requested_name,
            target_name,
            explicit_name,
            sha256,
        )?)
    });
    // Gone already if it was moved.
    let _ = fs::remove_file(&staged);
    placed
}

/// Gives a staged file its final name (`link`, or a move on drives without hard links), and tries
/// other names when someone else takes one first.
fn publish_staged_file(
    canonical_assets: &Path,
    staged: &Path,
    requested_name: &str,
    target_name: String,
    explicit_name: bool,
    sha256: &str,
) -> Result<(String, bool), DocError> {
    let prefix = sha256.get(..8).unwrap_or("copy");
    let mut candidates = vec![target_name];
    if !explicit_name {
        candidates.push(suffixed_name(requested_name, prefix));
        for number in 2..=5 {
            candidates.push(suffixed_name(requested_name, &format!("{prefix}-{number}")));
        }
        candidates.dedup();
    }
    for candidate in candidates {
        reject_symlink_child(canonical_assets, &candidate)?;
        let target = canonical_assets.join(&candidate);
        let placed = match fs::hard_link(staged, &target) {
            // Drives without hard links, such as exFAT ones, answer with either.
            Err(err)
                if matches!(
                    err.kind(),
                    ErrorKind::Unsupported | ErrorKind::PermissionDenied
                ) =>
            {
                rename_no_replace(staged, &target)
            }
            other => other,
        };
        match placed {
            Ok(()) => return Ok((candidate, true)),
            Err(err) if err.kind() == ErrorKind::AlreadyExists => {
                if existing_asset(canonical_assets, &candidate, sha256)? == Some(true) {
                    return Ok((candidate, false));
                }
                if explicit_name {
                    return Err(NAME_TAKEN);
                }
            }
            Err(source) => return Err(io_error(&target)(source)),
        }
    }
    Err(NAME_TAKEN)
}

const NAME_TAKEN: DocError = DocError::InvalidField {
    field: "asset_file_name",
    reason: "asset name already in use with different content",
};

/// Moves a file to a name that nobody uses, on a drive without hard links. An empty file holds the
/// name until the move, so that two imports at once cannot both get it.
fn rename_no_replace(from: &Path, to: &Path) -> Result<(), std::io::Error> {
    OpenOptions::new().write(true).create_new(true).open(to)?;
    fs::rename(from, to).inspect_err(|_| {
        let _ = fs::remove_file(to);
    })
}

/// Returns the name to use, and whether the file is there already.
fn resolve_asset_name(
    canonical_assets: &Path,
    requested_name: &str,
    explicit_name: bool,
    sha256: &str,
) -> Result<(String, bool), DocError> {
    let suffixed = suffixed_name(requested_name, sha256.get(..8).unwrap_or("copy"));
    for name in [requested_name, &suffixed] {
        match existing_asset(canonical_assets, name, sha256)? {
            None => return Ok((name.to_string(), false)),
            Some(true) => return Ok((name.to_string(), true)),
            Some(false) if explicit_name => break,
            Some(false) => {}
        }
    }
    Err(NAME_TAKEN)
}

/// Whether the file called `name` has this checksum. `None` when there is no such file.
fn existing_asset(
    canonical_assets: &Path,
    name: &str,
    sha256: &str,
) -> Result<Option<bool>, DocError> {
    reject_symlink_child(canonical_assets, name)?;
    match verify_existing_child_within_root(canonical_assets, name)? {
        Some(existing) if existing.is_file() => Ok(Some(sha256_file(&existing)? == sha256)),
        Some(_) => Err(DocError::InvalidField {
            field: "asset_file_name",
            reason: "existing asset path is not a regular file",
        }),
        None => Ok(None),
    }
}

fn reject_symlink_child(dir: &Path, child_name: &str) -> Result<(), DocError> {
    let candidate = dir.join(child_name);
    match fs::symlink_metadata(&candidate) {
        Ok(meta) if meta.file_type().is_symlink() => {
            Err(DocError::PathTraversal { path: candidate })
        }
        _ => Ok(()),
    }
}

fn suffixed_name(file_name: &str, suffix: &str) -> String {
    match file_name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => {
            format!("{stem}-{suffix}.{ext}")
        }
        _ => format!("{file_name}-{suffix}"),
    }
}

fn io_error(path: &Path) -> impl FnOnce(std::io::Error) -> DocError {
    let path = path.to_path_buf();
    |source| DocError::Io { path, source }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moving_without_hard_links_never_replaces_a_file() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let (from, to) = (tmp.path().join("from"), tmp.path().join("to"));
        fs::write(&from, b"new").expect("write");
        fs::write(&to, b"old").expect("write");
        let err = rename_no_replace(&from, &to).expect_err("the name is taken");
        assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&to).expect("read"), b"old");

        fs::remove_file(&to).expect("remove");
        rename_no_replace(&from, &to).expect("move");
        assert_eq!(fs::read(&to).expect("read"), b"new");

        assert!(rename_no_replace(&from, &tmp.path().join("other")).is_err());
        assert!(!tmp.path().join("other").exists(), "the name is free again");
    }
}
