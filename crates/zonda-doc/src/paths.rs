use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use crate::error::DocError;

/// Validates a single-component project name suitable for creating a folder under a projects root.
pub fn validate_project_name(name: &str) -> Result<&str, DocError> {
    if name.trim().is_empty() {
        return Err(DocError::InvalidProjectName {
            name: name.to_string(),
            reason: "project name cannot be empty or whitespace",
        });
    }

    if name.contains('\0') {
        return Err(DocError::InvalidProjectName {
            name: name.to_string(),
            reason: "project name cannot contain NUL bytes",
        });
    }

    if name.contains('/') || name.contains('\\') {
        return Err(DocError::InvalidProjectName {
            name: name.to_string(),
            reason: "project name cannot contain path separators",
        });
    }

    if name == "." || name == ".." {
        return Err(DocError::InvalidProjectName {
            name: name.to_string(),
            reason: "project name cannot be a relative directory segment",
        });
    }

    let mut components = Path::new(name).components();
    let first = components.next();
    let second = components.next();
    match (first, second) {
        (Some(Component::Normal(_)), None) => Ok(name),
        (
            Some(
                Component::ParentDir
                | Component::CurDir
                | Component::RootDir
                | Component::Prefix(_),
            ),
            _,
        )
        | (Some(Component::Normal(_)), Some(_))
        | (None, _) => Err(DocError::InvalidProjectName {
            name: name.to_string(),
            reason: "project name must be a single normal path segment",
        }),
    }
}

/// Rejects empty paths, NUL bytes, and any `..` parent-directory traversal component.
pub fn validate_no_traversal(path: &Path) -> Result<(), DocError> {
    if path.as_os_str().is_empty() {
        return Err(DocError::PathTraversal {
            path: path.to_path_buf(),
        });
    }

    if path.as_os_str().as_encoded_bytes().contains(&0) {
        return Err(DocError::PathTraversal {
            path: path.to_path_buf(),
        });
    }

    for component in path.components() {
        match component {
            Component::ParentDir => {
                return Err(DocError::PathTraversal {
                    path: path.to_path_buf(),
                });
            }
            Component::Normal(_)
            | Component::CurDir
            | Component::RootDir
            | Component::Prefix(_) => {}
        }
    }

    Ok(())
}

/// Verifies that an existing child entry inside `root_canonical` does not escape `root_canonical`
/// via symlinks. If the child does not yet exist, returns `Ok(None)`.
pub fn verify_existing_child_within_root(
    root_canonical: &Path,
    child_name: &str,
) -> Result<Option<PathBuf>, DocError> {
    let candidate = root_canonical.join(child_name);
    match fs::symlink_metadata(&candidate) {
        Ok(_) => {
            let canonical = fs::canonicalize(&candidate).map_err(|err| {
                if err.kind() == ErrorKind::NotFound {
                    DocError::PathTraversal {
                        path: candidate.clone(),
                    }
                } else {
                    DocError::Io {
                        path: candidate.clone(),
                        source: err,
                    }
                }
            })?;
            if !canonical.starts_with(root_canonical) {
                return Err(DocError::PathTraversal { path: candidate });
            }
            Ok(Some(canonical))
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

    #[test]
    fn valid_names_and_paths_pass() {
        assert_eq!(
            validate_project_name("My Film 2026").ok(),
            Some("My Film 2026")
        );
        assert!(validate_no_traversal(Path::new("/tmp/zonda/project")).is_ok());
        assert!(validate_no_traversal(Path::new("./relative/project")).is_ok());
    }

    #[test]
    fn traversal_components_are_rejected() {
        assert!(matches!(
            validate_no_traversal(Path::new("a/../b")),
            Err(DocError::PathTraversal { path: _ })
        ));
        assert!(matches!(
            validate_no_traversal(Path::new("")),
            Err(DocError::PathTraversal { path: _ })
        ));
    }
}
