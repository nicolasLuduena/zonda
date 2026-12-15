use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::bounds::{DEFAULT_MAX_JSON_DEPTH, ParseLimits, read_bounded_file};
use crate::document::{validate_bcp47_language_tag, validate_identifier, validate_label};
use crate::error::DocError;
use crate::paths::{validate_no_traversal, verify_existing_child_within_root};
use crate::project::write_atomic;

/// Project subdirectory holding attached Markdown Copy Docs.
pub const DOCS_DIR_NAME: &str = "docs";

/// Maximum UTF-8 byte length accepted for a single Markdown Copy Doc (512 KiB).
pub const MAX_COPY_DOC_BYTES: usize = 512 * 1024;

/// Maximum UTF-8 byte length accepted for a project-relative Copy Doc path.
pub const MAX_COPY_DOC_PATH_BYTES: usize = 512;

/// Maximum number of attached [`CopyDoc`] records allowed on a single [`crate::Deliverable`].
pub const MAX_COPY_DOCS_PER_DELIVERABLE: usize = 64;

/// Maximum number of Markdown Copy Docs retained or scanned inside a Project's `docs/` folder.
pub const MAX_COPY_DOCS_PER_PROJECT: usize = 256;

const MAX_COPY_DOC_DIR_DEPTH: usize = 8;

/// First-class attached Markdown document record referenced by a [`crate::Deliverable`].
///
/// The Markdown body itself is stored as plain UTF-8 text on disk strictly under `<project>/docs/`
/// at `path` (for example `"docs/script.md"` or `"docs/es/caption.md"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CopyDoc {
    pub id: String,
    pub title: String,
    /// Project-relative POSIX path strictly inside `docs/` ending with `.md`.
    pub path: String,
    /// Optional generic BCP-47 language tag (for example `"en"`, `"es"`, `"es-419"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
}

impl CopyDoc {
    /// Validates all fields of this [`CopyDoc`] record exhaustively without touching the filesystem.
    pub fn validate(&self) -> Result<(), DocError> {
        let Self {
            id,
            title,
            path,
            language,
        } = self;

        validate_identifier(id, "copy_doc.id")?;
        validate_label(title, "copy_doc.title")?;
        let _ = validate_copy_doc_rel_path(path)?;
        if let Some(tag) = language {
            validate_bcp47_language_tag(tag).map_err(|_| DocError::InvalidField {
                field: "copy_doc.language",
                reason: "invalid BCP-47 language tag",
            })?;
        }
        Ok(())
    }
}

/// Validates a project-relative POSIX Copy Doc path strictly under `docs/` ending with `.md`.
///
/// Rejects empty paths, NUL bytes, backslashes, absolute paths, `..` / `.` segments, hidden
/// dotfiles, paths outside `docs/`, excessive nesting depth, and non-`.md` files.
pub fn validate_copy_doc_path(rel_path: &str) -> Result<String, DocError> {
    if rel_path.is_empty()
        || rel_path.contains('\0')
        || rel_path.contains('\\')
        || rel_path.starts_with('/')
        || rel_path.ends_with('/')
        || rel_path.contains("//")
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

    // Check raw `/`-delimited segments first because `Path::components()` normalizes away
    // interior `.` segments (such as `docs/./caption.md`).
    for raw_seg in rel_path.split('/') {
        if raw_seg.is_empty()
            || raw_seg == "."
            || raw_seg == ".."
            || raw_seg.starts_with('.')
            || raw_seg.chars().any(char::is_control)
        {
            return Err(DocError::PathTraversal {
                path: path.to_path_buf(),
            });
        }
    }

    let mut segments: Vec<&str> = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(seg) => {
                let seg_str = seg.to_str().ok_or_else(|| DocError::PathTraversal {
                    path: path.to_path_buf(),
                })?;
                if seg_str.is_empty() || seg_str.starts_with('.') {
                    return Err(DocError::PathTraversal {
                        path: path.to_path_buf(),
                    });
                }
                if seg_str.trim().is_empty() || seg_str.starts_with(' ') || seg_str.ends_with(' ') {
                    return Err(DocError::InvalidField {
                        field: "copy_doc.path",
                        reason: "Copy Doc path segments cannot have leading or trailing whitespace",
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

    if rel_path.len() > MAX_COPY_DOC_PATH_BYTES {
        return Err(DocError::InvalidField {
            field: "copy_doc.path",
            reason: "Copy Doc path exceeds maximum allowed length",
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
    if stem.trim().is_empty() || stem == "." || stem == ".." {
        return Err(DocError::InvalidField {
            field: "copy_doc.path",
            reason: "Copy Doc filename stem cannot be empty",
        });
    }

    Ok(segments.join("/"))
}

/// Validates a project-relative POSIX Markdown path strictly under `docs/` and returns a
/// normalized [`PathBuf`] without touching disk.
pub fn validate_copy_doc_rel_path(rel_path: &str) -> Result<PathBuf, DocError> {
    let normalized = validate_copy_doc_path(rel_path)?;
    let mut path = PathBuf::new();
    for seg in normalized.split('/') {
        path.push(seg);
    }
    Ok(path)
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

/// Validates and resolves a project-relative `docs/...md` path strictly inside canonical
/// `<project>/docs/` without creating any directories or files.
///
/// Rejects traversal (`..`), absolute paths, backslashes, non-`.md` paths, and any symlink along
/// `<project>/docs/` or its descendants.
pub fn resolve_copy_doc_path(
    project_dir: &Path,
    copy_doc_rel_path: &str,
) -> Result<PathBuf, DocError> {
    validate_no_traversal(project_dir)?;
    let rel = validate_copy_doc_rel_path(copy_doc_rel_path)?;

    let canonical_project = fs::canonicalize(project_dir).map_err(|source| DocError::Io {
        path: project_dir.to_path_buf(),
        source,
    })?;
    if !canonical_project.is_dir() {
        return Err(DocError::NotADirectory {
            path: canonical_project,
        });
    }

    let docs_candidate = canonical_project.join(DOCS_DIR_NAME);
    let docs_root = match check_existing_non_symlink(&canonical_project, DOCS_DIR_NAME)? {
        Some(existing) => {
            if !existing.is_dir() {
                return Err(DocError::NotADirectory { path: existing });
            }
            existing
        }
        None => docs_candidate,
    };

    let tail_segments: Vec<&str> = rel
        .components()
        .skip(1)
        .map(|component| match component {
            Component::Normal(seg) => seg.to_str().ok_or_else(|| DocError::PathTraversal {
                path: PathBuf::from(copy_doc_rel_path),
            }),
            Component::ParentDir
            | Component::CurDir
            | Component::RootDir
            | Component::Prefix(_) => Err(DocError::PathTraversal {
                path: PathBuf::from(copy_doc_rel_path),
            }),
        })
        .collect::<Result<Vec<_>, _>>()?;

    let last_idx = tail_segments.len().saturating_sub(1);
    let mut current = docs_root.clone();
    let mut missing_ancestor = !docs_root.exists();

    for (idx, seg) in tail_segments.iter().enumerate() {
        if missing_ancestor {
            current = current.join(seg);
            continue;
        }
        match check_existing_non_symlink(&current, seg)? {
            Some(existing) => {
                if !existing.starts_with(&docs_root) {
                    return Err(DocError::PathTraversal {
                        path: PathBuf::from(copy_doc_rel_path),
                    });
                }
                if idx < last_idx {
                    if !existing.is_dir() {
                        return Err(DocError::NotADirectory { path: existing });
                    }
                } else if !existing.is_file() {
                    return Err(DocError::InvalidField {
                        field: "copy_doc.path",
                        reason: "Copy Doc target must be a regular file",
                    });
                }
                current = existing;
            }
            None => {
                missing_ancestor = true;
                current = current.join(seg);
            }
        }
    }

    Ok(current)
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
        max_depth: DEFAULT_MAX_JSON_DEPTH,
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
            if name_str.starts_with(' ')
                || name_str.ends_with(' ')
                || name_str.chars().any(char::is_control)
            {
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

/// Safely reads and validates a single UTF-8 Markdown Copy Doc strictly inside `<project>/docs/`.
pub fn read_copy_doc(project_dir: &Path, rel_path: &str) -> Result<String, DocError> {
    let resolved = resolve_copy_doc_path(project_dir, rel_path)?;
    let sym_meta = fs::symlink_metadata(&resolved).map_err(|source| DocError::Io {
        path: resolved.clone(),
        source,
    })?;
    if sym_meta.file_type().is_symlink() {
        return Err(DocError::PathTraversal { path: resolved });
    }
    if !sym_meta.is_file() {
        return Err(DocError::InvalidField {
            field: "copy_doc.path",
            reason: "Copy Doc target must be a regular file",
        });
    }
    let limits = ParseLimits {
        max_bytes: MAX_COPY_DOC_BYTES,
        max_depth: DEFAULT_MAX_JSON_DEPTH,
    };
    let bytes = read_bounded_file(&resolved, limits)?;
    let text = std::str::from_utf8(&bytes).map_err(|source| DocError::InvalidUtf8 { source })?;
    validate_copy_doc_content(text)?;
    Ok(text.to_string())
}

/// Atomically writes UTF-8 Markdown `content` to `<project>/<rel_path>`, creating
/// `<project>/docs/` and nested subdirectories safely without following symlinks.
pub fn write_copy_doc_atomic(
    project_dir: &Path,
    rel_path: &str,
    content: &str,
) -> Result<PathBuf, DocError> {
    let rel = validate_copy_doc_rel_path(rel_path)?;
    validate_copy_doc_content(content)?;
    let resolved = resolve_copy_doc_path(project_dir, rel_path)?;

    let canonical_project = fs::canonicalize(project_dir).map_err(|source| DocError::Io {
        path: project_dir.to_path_buf(),
        source,
    })?;

    let segments: Vec<&str> = rel
        .components()
        .map(|component| match component {
            Component::Normal(seg) => seg.to_str().ok_or_else(|| DocError::PathTraversal {
                path: PathBuf::from(rel_path),
            }),
            Component::ParentDir
            | Component::CurDir
            | Component::RootDir
            | Component::Prefix(_) => Err(DocError::PathTraversal {
                path: PathBuf::from(rel_path),
            }),
        })
        .collect::<Result<Vec<_>, _>>()?;

    let Some((file_name, dir_segments)) = segments.split_last() else {
        return Err(DocError::PathTraversal {
            path: PathBuf::from(rel_path),
        });
    };

    let mut parent = canonical_project.clone();
    for seg in dir_segments {
        parent = match check_existing_non_symlink(&parent, seg)? {
            Some(existing) => {
                if !existing.is_dir() {
                    return Err(DocError::NotADirectory { path: existing });
                }
                existing
            }
            None => {
                let next_dir = parent.join(seg);
                fs::create_dir(&next_dir).map_err(|source| DocError::Io {
                    path: next_dir.clone(),
                    source,
                })?;
                let verified =
                    check_existing_non_symlink(&parent, seg)?.ok_or_else(|| DocError::Io {
                        path: next_dir,
                        source: std::io::Error::new(
                            ErrorKind::NotFound,
                            "created docs subdirectory missing",
                        ),
                    })?;
                if !verified.starts_with(&canonical_project) || !verified.is_dir() {
                    return Err(DocError::PathTraversal {
                        path: PathBuf::from(rel_path),
                    });
                }
                verified
            }
        };
    }

    // Re-verify the target file slot is not a symlink or directory right before atomic rename.
    if let Some(existing_target) = check_existing_non_symlink(&parent, file_name)?
        && !existing_target.is_file()
    {
        return Err(DocError::InvalidField {
            field: "copy_doc.path",
            reason: "Copy Doc target must be a regular file",
        });
    }

    let written = write_atomic(&parent, file_name, content.as_bytes())?;
    debug_assert_eq!(written, resolved);
    Ok(written)
}

/// Removes an existing Markdown Copy Doc strictly inside `<project>/docs/` if it exists, and
/// prunes any newly empty intermediate subdirectories under `<project>/docs/`.
pub fn remove_copy_doc_file(project_dir: &Path, rel_path: &str) -> Result<(), DocError> {
    let resolved = resolve_copy_doc_path(project_dir, rel_path)?;
    match fs::symlink_metadata(&resolved) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(DocError::PathTraversal { path: resolved });
            }
            if !meta.is_file() {
                return Err(DocError::InvalidField {
                    field: "copy_doc.path",
                    reason: "Copy Doc target must be a regular file",
                });
            }
            fs::remove_file(&resolved).map_err(|source| DocError::Io {
                path: resolved.clone(),
                source,
            })?;
        }
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
        Err(source) => {
            return Err(DocError::Io {
                path: resolved,
                source,
            });
        }
    }

    // Best-effort cleanup of empty nested subdirectories strictly inside `<project>/docs/`.
    if let Ok(canonical_project) = fs::canonicalize(project_dir)
        && let Ok(Some(canonical_docs)) =
            check_existing_non_symlink(&canonical_project, DOCS_DIR_NAME)
    {
        let mut cursor = resolved.parent();
        while let Some(dir) = cursor {
            if dir == canonical_docs || !dir.starts_with(&canonical_docs) {
                break;
            }
            if fs::remove_dir(dir).is_err() {
                break;
            }
            cursor = dir.parent();
        }
    }

    Ok(())
}

/// Safely removes a Markdown Copy Doc strictly inside `<project>/docs/` if it exists.
pub fn remove_copy_doc(project_dir: &Path, rel_path: &str) -> Result<(), DocError> {
    remove_copy_doc_file(project_dir, rel_path)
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
        let target = resolve_copy_doc_path(project_dir, rel_path)?;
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
            remove_copy_doc_file(project_dir, existing_path)?;
        }
    }

    Ok(())
}

fn check_existing_non_symlink(
    root_canonical: &Path,
    child_name: &str,
) -> Result<Option<PathBuf>, DocError> {
    let candidate = root_canonical.join(child_name);
    match fs::symlink_metadata(&candidate) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(DocError::PathTraversal { path: candidate });
            }
            verify_existing_child_within_root(root_canonical, child_name)
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(source) => Err(DocError::Io {
            path: candidate,
            source,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::init_project_in_dir;
    use tempfile::TempDir;

    #[test]
    fn valid_copy_doc_paths_normalize_cleanly() {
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
        assert_eq!(
            validate_copy_doc_rel_path("docs/script.md").expect("valid top-level"),
            PathBuf::from("docs/script.md")
        );
        assert_eq!(
            validate_copy_doc_rel_path("docs/es/launch-caption.md").expect("valid nested"),
            PathBuf::from("docs/es/launch-caption.md")
        );
    }

    #[test]
    fn invalid_copy_doc_paths_are_rejected_with_structured_errors() {
        for bad in [
            "",
            "caption.md",
            "docs",
            "docs/",
            "../secret.md",
            "docs/../secret.md",
            "docs/../../etc/passwd.md",
            "docs/./a.md",
            "docs//a.md",
            "/docs/a.md",
            "/etc/passwd.md",
            "assets/a.md",
            "docs\\a.md",
            "docs/.md",
            "docs/.hidden.md",
            "docs/sub/.hidden/a.md",
            "docs/a\0b.md",
        ] {
            assert!(
                matches!(
                    validate_copy_doc_rel_path(bad),
                    Err(DocError::PathTraversal { .. })
                ),
                "expected PathTraversal for {bad:?}"
            );
        }

        for bad_ext in [
            "docs/readme.txt",
            "docs/readme.MD",
            "docs/readme",
            "docs/ .md",
            "docs/ leading-space.md",
        ] {
            assert!(
                matches!(
                    validate_copy_doc_rel_path(bad_ext),
                    Err(DocError::InvalidField { .. })
                ),
                "expected InvalidField for {bad_ext:?}"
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
