use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use crate::bounds::{ParseLimits, read_bounded_file};
use crate::error::DocError;
use crate::paths::validate_no_traversal;
use crate::project::write_atomic;

/// Project subdirectory holding attached Markdown Copy Docs.
pub const DOCS_DIR_NAME: &str = "docs";

/// Maximum UTF-8 byte length accepted for a single Markdown Copy Doc (512 KiB).
pub const MAX_COPY_DOC_BYTES: usize = 512 * 1024;

/// Maximum number of Markdown Copy Docs retained or scanned inside a Project's `docs/` folder.
pub const MAX_COPY_DOCS_PER_PROJECT: usize = 256;

const MAX_COPY_DOC_PATH_BYTES: usize = 512;
const MAX_COPY_DOC_DIR_DEPTH: usize = 8;

/// Validates a project-relative POSIX Copy Doc path strictly under `docs/` ending with `.md`.
pub fn validate_copy_doc_path(rel_path: &str) -> Result<String, DocError> {
    if rel_path.is_empty()
        || rel_path.len() > MAX_COPY_DOC_PATH_BYTES
        || rel_path.contains('\0')
        || rel_path.contains('\\')
        || rel_path.chars().any(char::is_control)
    {
        return Err(DocError::PathTraversal {
            path: PathBuf::from(rel_path),
        });
    }

    let path = Path::new(rel_path);
    if path.is_absolute() {
        return Err(DocError::PathTraversal {
            path: path.to_path_buf(),
        });
    }

    let mut segments: Vec<&str> = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(seg) => {
                let seg_str = seg.to_str().ok_or_else(|| DocError::PathTraversal {
                    path: path.to_path_buf(),
                })?;
                if seg_str.is_empty()
                    || seg_str.starts_with('.')
                    || seg_str.ends_with(' ')
                    || seg_str.starts_with(' ')
                {
                    return Err(DocError::PathTraversal {
                        path: path.to_path_buf(),
                    });
                }
                segments.push(seg_str);
            }
            Component::ParentDir
            | Component::CurDir
            | Component::RootDir
            | Component::Prefix(_) => {
                return Err(DocError::PathTraversal {
                    path: path.to_path_buf(),
                });
            }
        }
    }

    if segments.first().copied() != Some(DOCS_DIR_NAME)
        || segments.len() < 2
        || segments.len() > MAX_COPY_DOC_DIR_DEPTH.saturating_add(1)
    {
        return Err(DocError::PathTraversal {
            path: path.to_path_buf(),
        });
    }

    let Some(file_name) = segments.last().copied() else {
        return Err(DocError::PathTraversal {
            path: path.to_path_buf(),
        });
    };
    let Some(stem) = file_name.strip_suffix(".md") else {
        return Err(DocError::InvalidField {
            field: "copy_doc.path",
            reason: "Copy Doc path must end with `.md`",
        });
    };
    if stem.is_empty() {
        return Err(DocError::InvalidField {
            field: "copy_doc.path",
            reason: "Copy Doc filename stem cannot be empty",
        });
    }

    Ok(segments.join("/"))
}

/// Validates Markdown Copy Doc content bounds and rejects NUL bytes.
pub fn validate_copy_doc_content(content: &str) -> Result<(), DocError> {
    if content.len() > MAX_COPY_DOC_BYTES {
        return Err(DocError::FileTooLarge {
            actual: content.len() as u64,
            max: MAX_COPY_DOC_BYTES,
        });
    }
    if content.contains('\0') {
        return Err(DocError::InvalidField {
            field: "copy_doc.content",
            reason: "Copy Doc content cannot contain NUL bytes",
        });
    }
    Ok(())
}

/// Reads all valid Markdown Copy Docs under canonical `<project>/docs/` into a deterministic map
/// keyed by project-relative POSIX path (`docs/.../*.md`).
///
/// Returns an empty map if `docs/` does not exist, is a symlink, or is not a directory. Invalid
/// entries encountered during directory scanning (symlinks, oversized files, non-UTF-8 files or
/// filenames, invalid path segments, nesting beyond depth 8, or files beyond the 256-doc cap) are
/// skipped rather than failing project open; hard validation guards remain enforced on explicit
/// read/write/delete/restore operations.
pub fn read_copy_docs(project_dir: &Path) -> Result<BTreeMap<String, String>, DocError> {
    validate_no_traversal(project_dir)?;
    let canonical_project = fs::canonicalize(project_dir).map_err(|source| DocError::Io {
        path: project_dir.to_path_buf(),
        source,
    })?;
    if !canonical_project.is_dir() {
        return Err(DocError::NotADirectory {
            path: canonical_project,
        });
    }

    let docs_path = canonical_project.join(DOCS_DIR_NAME);
    let docs_sym = match fs::symlink_metadata(&docs_path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(source) => {
            return Err(DocError::Io {
                path: docs_path,
                source,
            });
        }
    };
    if docs_sym.file_type().is_symlink() || !docs_sym.is_dir() {
        return Ok(BTreeMap::new());
    }
    let Ok(canonical_docs) = fs::canonicalize(&docs_path) else {
        return Ok(BTreeMap::new());
    };
    if !canonical_docs.starts_with(&canonical_project) || !canonical_docs.is_dir() {
        return Ok(BTreeMap::new());
    }

    let mut out = BTreeMap::new();
    let limits = ParseLimits {
        max_bytes: MAX_COPY_DOC_BYTES,
        max_depth: 1,
    };
    scan_copy_docs_recursive(
        &canonical_docs,
        &canonical_docs,
        DOCS_DIR_NAME,
        0,
        limits,
        &mut out,
    )?;
    Ok(out)
}

fn scan_copy_docs_recursive(
    canonical_docs_root: &Path,
    current_dir: &Path,
    rel_prefix: &str,
    depth: usize,
    limits: ParseLimits,
    out: &mut BTreeMap<String, String>,
) -> Result<(), DocError> {
    if depth > MAX_COPY_DOC_DIR_DEPTH || out.len() >= MAX_COPY_DOCS_PER_PROJECT {
        return Ok(());
    }

    let mut entries: Vec<(String, PathBuf)> = Vec::new();
    let read_dir = fs::read_dir(current_dir).map_err(|source| DocError::Io {
        path: current_dir.to_path_buf(),
        source,
    })?;
    for entry_res in read_dir {
        let entry = entry_res.map_err(|source| DocError::Io {
            path: current_dir.to_path_buf(),
            source,
        })?;
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if name_str.starts_with('.') {
            continue;
        }
        entries.push((name_str.to_string(), entry.path()));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));

    for (name_str, entry_path) in entries {
        if out.len() >= MAX_COPY_DOCS_PER_PROJECT {
            break;
        }
        let Ok(sym_meta) = fs::symlink_metadata(&entry_path) else {
            continue;
        };
        if sym_meta.file_type().is_symlink() {
            continue;
        }
        let Ok(canonical_child) = fs::canonicalize(&entry_path) else {
            continue;
        };
        if !canonical_child.starts_with(canonical_docs_root) {
            continue;
        }

        let child_rel = format!("{rel_prefix}/{name_str}");
        if sym_meta.is_dir() {
            if name_str.starts_with(' ') || name_str.ends_with(' ') || name_str.chars().any(char::is_control) {
                continue;
            }
            scan_copy_docs_recursive(
                canonical_docs_root,
                &canonical_child,
                &child_rel,
                depth.saturating_add(1),
                limits,
                out,
            )?;
        } else if sym_meta.is_file() && name_str.ends_with(".md") {
            let Ok(validated_rel) = validate_copy_doc_path(&child_rel) else {
                continue;
            };
            let Ok(bytes) = read_bounded_file(&canonical_child, limits) else {
                continue;
            };
            let Ok(text) = std::str::from_utf8(&bytes) else {
                continue;
            };
            if validate_copy_doc_content(text).is_err() {
                continue;
            }
            out.insert(validated_rel, text.to_string());
        }
    }

    Ok(())
}

/// Reads a single validated Markdown Copy Doc strictly inside `<project>/docs/`.
pub fn read_copy_doc(project_dir: &Path, rel_path: &str) -> Result<String, DocError> {
    let normalized = validate_copy_doc_path(rel_path)?;
    let (canonical_docs, parent_dir, file_name) =
        resolve_copy_doc_target(project_dir, &normalized, false)?;
    let target = parent_dir.join(&file_name);
    let sym_meta = fs::symlink_metadata(&target).map_err(|source| DocError::Io {
        path: target.clone(),
        source,
    })?;
    if sym_meta.file_type().is_symlink() {
        return Err(DocError::PathTraversal { path: target });
    }
    let canonical_target = fs::canonicalize(&target).map_err(|source| DocError::Io {
        path: target.clone(),
        source,
    })?;
    if !canonical_target.starts_with(&canonical_docs) {
        return Err(DocError::PathTraversal { path: target });
    }
    if !canonical_target.is_file() {
        return Err(DocError::InvalidField {
            field: "copy_doc.path",
            reason: "Copy Doc target must be a regular file",
        });
    }
    let limits = ParseLimits {
        max_bytes: MAX_COPY_DOC_BYTES,
        max_depth: 1,
    };
    let bytes = read_bounded_file(&canonical_target, limits)?;
    let text = std::str::from_utf8(&bytes).map_err(|source| DocError::InvalidUtf8 { source })?;
    validate_copy_doc_content(text)?;
    Ok(text.to_string())
}

/// Atomically writes a validated Markdown Copy Doc strictly inside `<project>/docs/`.
pub fn write_copy_doc_atomic(
    project_dir: &Path,
    rel_path: &str,
    content: &str,
) -> Result<PathBuf, DocError> {
    let normalized = validate_copy_doc_path(rel_path)?;
    validate_copy_doc_content(content)?;
    let (canonical_docs, parent_dir, file_name) =
        resolve_copy_doc_target(project_dir, &normalized, true)?;

    let target = parent_dir.join(&file_name);
    match fs::symlink_metadata(&target) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(DocError::PathTraversal { path: target });
            }
            if !meta.is_file() {
                return Err(DocError::InvalidField {
                    field: "copy_doc.path",
                    reason: "Copy Doc target must be a regular file",
                });
            }
            let canonical_target = fs::canonicalize(&target).map_err(|source| DocError::Io {
                path: target.clone(),
                source,
            })?;
            if !canonical_target.starts_with(&canonical_docs) {
                return Err(DocError::PathTraversal { path: target });
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(source) => {
            return Err(DocError::Io {
                path: target,
                source,
            });
        }
    }

    write_atomic(&parent_dir, &file_name, content.as_bytes())
}

/// Safely removes a Markdown Copy Doc strictly inside `<project>/docs/` if it exists.
pub fn remove_copy_doc(project_dir: &Path, rel_path: &str) -> Result<(), DocError> {
    let normalized = validate_copy_doc_path(rel_path)?;
    let (canonical_docs, parent_dir, file_name) =
        match resolve_copy_doc_target(project_dir, &normalized, false) {
            Ok(parts) => parts,
            Err(DocError::Io { source, .. }) if source.kind() == ErrorKind::NotFound => {
                return Ok(());
            }
            Err(err) => return Err(err),
        };

    let target = parent_dir.join(&file_name);
    match fs::symlink_metadata(&target) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(DocError::PathTraversal { path: target });
            }
            let canonical_target = fs::canonicalize(&target).map_err(|source| DocError::Io {
                path: target.clone(),
                source,
            })?;
            if !canonical_target.starts_with(&canonical_docs) {
                return Err(DocError::PathTraversal { path: target });
            }
            if !canonical_target.is_file() {
                return Err(DocError::InvalidField {
                    field: "copy_doc.path",
                    reason: "Copy Doc target must be a regular file",
                });
            }
            fs::remove_file(&canonical_target).map_err(|source| DocError::Io {
                path: canonical_target,
                source,
            })
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(source) => Err(DocError::Io {
            path: target,
            source,
        }),
    }
}

/// Pre-validates that synchronizing `desired` against tracked `current` Copy Docs will not
/// overwrite any untracked or skipped file/symlink already present on disk under `<project>/docs/`.
pub fn validate_copy_doc_sync_targets(
    project_dir: &Path,
    current: &BTreeMap<String, String>,
    desired: &BTreeMap<String, String>,
) -> Result<(), DocError> {
    if desired.len() > MAX_COPY_DOCS_PER_PROJECT {
        return Err(DocError::InvalidField {
            field: "copy_docs",
            reason: "project exceeds maximum allowed Copy Docs (256)",
        });
    }
    for (rel_path, content) in desired {
        let normalized = validate_copy_doc_path(rel_path)?;
        if normalized != *rel_path {
            return Err(DocError::PathTraversal {
                path: PathBuf::from(rel_path),
            });
        }
        validate_copy_doc_content(content)?;
    }

    for rel_path in desired.keys() {
        if current.contains_key(rel_path) {
            continue;
        }
        match resolve_copy_doc_target(project_dir, rel_path, false) {
            Ok((_canonical_docs, parent_dir, file_name)) => {
                let target = parent_dir.join(&file_name);
                match fs::symlink_metadata(&target) {
                    Ok(meta) => {
                        if meta.file_type().is_symlink() {
                            return Err(DocError::PathTraversal { path: target });
                        }
                        return Err(DocError::InvalidField {
                            field: "copy_doc.path",
                            reason: "refusing to overwrite untracked or skipped file on disk",
                        });
                    }
                    Err(err) if err.kind() == ErrorKind::NotFound => {}
                    Err(source) => {
                        return Err(DocError::Io {
                            path: target,
                            source,
                        });
                    }
                }
            }
            Err(DocError::Io { source, .. }) if source.kind() == ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
    }

    Ok(())
}

/// Synchronizes `<project>/docs/**/*.md` on disk to match `desired` atomically per file,
/// pre-validating every path, content, and untracked on-disk collision before mutating disk.
pub fn sync_copy_docs_to_disk(
    project_dir: &Path,
    desired: &BTreeMap<String, String>,
) -> Result<(), DocError> {
    let current = read_copy_docs(project_dir)?;
    validate_copy_doc_sync_targets(project_dir, &current, desired)?;
    if current == *desired {
        return Ok(());
    }

    for (rel_path, content) in desired {
        if current.get(rel_path).map(String::as_str) != Some(content.as_str()) {
            let _ = write_copy_doc_atomic(project_dir, rel_path, content)?;
        }
    }

    for existing_path in current.keys() {
        if !desired.contains_key(existing_path) {
            remove_copy_doc(project_dir, existing_path)?;
        }
    }

    Ok(())
}

fn resolve_copy_doc_target(
    project_dir: &Path,
    normalized_rel: &str,
    create_parents: bool,
) -> Result<(PathBuf, PathBuf, String), DocError> {
    validate_no_traversal(project_dir)?;
    let canonical_project = fs::canonicalize(project_dir).map_err(|source| DocError::Io {
        path: project_dir.to_path_buf(),
        source,
    })?;
    if !canonical_project.is_dir() {
        return Err(DocError::NotADirectory {
            path: canonical_project,
        });
    }

    let docs_path = canonical_project.join(DOCS_DIR_NAME);
    let canonical_docs = match fs::symlink_metadata(&docs_path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(DocError::PathTraversal { path: docs_path });
            }
            let canon = fs::canonicalize(&docs_path).map_err(|source| DocError::Io {
                path: docs_path.clone(),
                source,
            })?;
            if !canon.starts_with(&canonical_project) {
                return Err(DocError::PathTraversal { path: docs_path });
            }
            if !canon.is_dir() {
                return Err(DocError::NotADirectory { path: canon });
            }
            canon
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {
            if !create_parents {
                return Err(DocError::Io {
                    path: docs_path,
                    source: err,
                });
            }
            fs::create_dir(&docs_path).map_err(|source| DocError::Io {
                path: docs_path.clone(),
                source,
            })?;
            fs::canonicalize(&docs_path).map_err(|source| DocError::Io {
                path: docs_path,
                source,
            })?
        }
        Err(source) => {
            return Err(DocError::Io {
                path: docs_path,
                source,
            });
        }
    };

    let segments: Vec<&str> = normalized_rel.split('/').collect();
    let Some((&file_name, dir_segments)) = segments.split_last() else {
        return Err(DocError::PathTraversal {
            path: PathBuf::from(normalized_rel),
        });
    };

    let mut current = canonical_docs.clone();
    // Skip leading `docs` segment.
    for seg in dir_segments.iter().skip(1) {
        let next_path = current.join(seg);
        match fs::symlink_metadata(&next_path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(DocError::PathTraversal { path: next_path });
                }
                let canon = fs::canonicalize(&next_path).map_err(|source| DocError::Io {
                    path: next_path.clone(),
                    source,
                })?;
                if !canon.starts_with(&canonical_docs) {
                    return Err(DocError::PathTraversal { path: next_path });
                }
                if !canon.is_dir() {
                    return Err(DocError::NotADirectory { path: canon });
                }
                current = canon;
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {
                if !create_parents {
                    return Err(DocError::Io {
                        path: next_path,
                        source: err,
                    });
                }
                fs::create_dir(&next_path).map_err(|source| DocError::Io {
                    path: next_path.clone(),
                    source,
                })?;
                let canon = fs::canonicalize(&next_path).map_err(|source| DocError::Io {
                    path: next_path.clone(),
                    source,
                })?;
                if !canon.starts_with(&canonical_docs) {
                    return Err(DocError::PathTraversal { path: next_path });
                }
                current = canon;
            }
            Err(source) => {
                return Err(DocError::Io {
                    path: next_path,
                    source,
                });
            }
        }
    }

    Ok((canonical_docs, current, file_name.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::init_project_in_dir;
    use tempfile::TempDir;

    #[test]
    fn copy_doc_path_validation_enforces_docs_md_and_blocks_traversal() {
        assert_eq!(
            validate_copy_doc_path("docs/caption.md").ok().as_deref(),
            Some("docs/caption.md")
        );
        assert_eq!(
            validate_copy_doc_path("docs/campaign/script.md")
                .ok()
                .as_deref(),
            Some("docs/campaign/script.md")
        );

        for bad in [
            "",
            "caption.md",
            "docs/",
            "docs/.md",
            "docs/.hidden.md",
            "docs/caption.txt",
            "docs/../zonda.json",
            "docs/../../etc/passwd.md",
            "/etc/passwd.md",
            "docs\\caption.md",
            "docs/cap\0tion.md",
        ] {
            assert!(
                validate_copy_doc_path(bad).is_err(),
                "expected error for bad path `{bad:?}`"
            );
        }
    }

    #[test]
    fn write_read_sync_and_symlink_escape_guards_work() {
        let tmp = TempDir::new().expect("tempdir");
        let (canonical_dir, _) =
            init_project_in_dir(&tmp.path().join("proj"), "Copy Test", "2026-12-15T10:00:00Z")
                .expect("init");

        assert!(read_copy_docs(&canonical_dir).expect("empty").is_empty());

        let _ = write_copy_doc_atomic(&canonical_dir, "docs/caption.md", "# Hello\n")
            .expect("write caption");
        let _ = write_copy_doc_atomic(&canonical_dir, "docs/sub/script.md", "Line 1\n")
            .expect("write script");

        let loaded = read_copy_docs(&canonical_dir).expect("read all");
        assert_eq!(loaded.len(), 2);
        assert_eq!(
            loaded.get("docs/caption.md").map(String::as_str),
            Some("# Hello\n")
        );
        assert_eq!(
            loaded.get("docs/sub/script.md").map(String::as_str),
            Some("Line 1\n")
        );

        let mut desired = BTreeMap::new();
        desired.insert("docs/caption.md".to_string(), "# Updated\n".to_string());
        sync_copy_docs_to_disk(&canonical_dir, &desired).expect("sync");

        let after_sync = read_copy_docs(&canonical_dir).expect("read after sync");
        assert_eq!(after_sync, desired);
        assert!(!canonical_dir.join("docs/sub/script.md").exists());

        // Invalid entries under docs/ (oversized, non-UTF-8, spaced segment, deep nesting, symlinks)
        // are skipped by scan so existing projects remain openable, while explicit read/write paths
        // still enforce hard guards.
        fs::write(
            canonical_dir.join("docs/oversized.md"),
            "x".repeat(MAX_COPY_DOC_BYTES + 1024),
        )
        .expect("write oversized");
        fs::write(canonical_dir.join("docs/non_utf8.md"), [0xff, 0xfe, 0x00]).expect("write bin");
        fs::write(canonical_dir.join("docs/ leading-space.md"), "# Spaced\n")
            .expect("write spaced");
        let deep_dir = canonical_dir.join("docs/a/b/c/d/e/f/g/h/i");
        fs::create_dir_all(&deep_dir).expect("deep dir");
        fs::write(deep_dir.join("too_deep.md"), "# Deep\n").expect("write deep");

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let outside = tmp.path().join("outside.md");
            fs::write(&outside, "secret").expect("write outside");
            symlink(&outside, canonical_dir.join("docs/escape.md")).expect("symlink");

            let outside_dir = tmp.path().join("outside-brand");
            fs::create_dir_all(&outside_dir).expect("outside dir");
            fs::write(outside_dir.join("brand.md"), "brand").expect("brand doc");
            symlink(&outside_dir, canonical_dir.join("docs/brand")).expect("symlink dir");

            assert!(read_copy_doc(&canonical_dir, "docs/escape.md").is_err());
            assert!(write_copy_doc_atomic(&canonical_dir, "docs/escape.md", "nope").is_err());
        }

        let scanned = read_copy_docs(&canonical_dir).expect("scan skips invalid entries");
        assert_eq!(scanned, desired);

        // Attempting to sync a new Copy Doc onto a skipped/untracked path on disk must fail
        // without overwriting or deleting the user's original file.
        let mut colliding = desired.clone();
        colliding.insert("docs/oversized.md".to_string(), "replacement".to_string());
        assert!(sync_copy_docs_to_disk(&canonical_dir, &colliding).is_err());
        assert_eq!(
            fs::metadata(canonical_dir.join("docs/oversized.md"))
                .expect("oversized still exists")
                .len(),
            (MAX_COPY_DOC_BYTES + 1024) as u64
        );

        let mut colliding_bin = desired.clone();
        colliding_bin.insert("docs/non_utf8.md".to_string(), "replacement".to_string());
        assert!(sync_copy_docs_to_disk(&canonical_dir, &colliding_bin).is_err());
        assert_eq!(
            fs::read(canonical_dir.join("docs/non_utf8.md")).expect("binary still intact"),
            vec![0xff, 0xfe, 0x00]
        );
    }
}
