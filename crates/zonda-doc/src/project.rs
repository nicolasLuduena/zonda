use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::bounds::{ParseLimits, read_bounded_file, validate_json_depth};
use crate::document::{Composition, Deliverable, SmartMedia};
use crate::error::DocError;
use crate::paths::{
    validate_no_traversal, validate_project_name, verify_existing_child_within_root,
};

/// Current `zonda.json` schema version.
pub const SCHEMA_VERSION: u32 = 1;

/// Canonical Git-friendly document filename stored at the root of a Zonda Project.
pub const PROJECT_FILE_NAME: &str = "zonda.json";

/// Gitignored machine-local internals directory stored inside a Zonda Project.
pub const INTERNALS_DIR_NAME: &str = ".zonda";

const GITIGNORE_FILE_NAME: &str = ".gitignore";
const GITIGNORE_INTERNALS_ENTRY: &str = ".zonda/";

static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Core metadata, static Compositions, Deliverables, Smart Media records, and namespaced extensions persisted in `zonda.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Project {
    pub schema_version: u32,
    pub title: String,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub media: BTreeMap<String, SmartMedia>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub compositions: BTreeMap<String, Composition>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub deliverables: BTreeMap<String, Deliverable>,
    #[serde(default)]
    pub ext: BTreeMap<String, serde_json::Value>,
}

impl Project {
    /// Creates a new `Project` document with `SCHEMA_VERSION` and empty collections.
    pub fn new(title: impl Into<String>, timestamp: impl Into<String>) -> Result<Self, DocError> {
        let title = title.into();
        let ts = timestamp.into();
        let project = Self {
            schema_version: SCHEMA_VERSION,
            title,
            created_at: ts.clone(),
            updated_at: ts,
            media: BTreeMap::new(),
            compositions: BTreeMap::new(),
            deliverables: BTreeMap::new(),
            ext: BTreeMap::new(),
        };
        project.validate()?;
        Ok(project)
    }

    /// Validates all fields of `Project` exhaustively.
    pub fn validate(&self) -> Result<(), DocError> {
        let Self {
            schema_version,
            title,
            created_at,
            updated_at,
            media,
            compositions,
            deliverables,
            ext,
        } = self;

        if *schema_version != SCHEMA_VERSION {
            return Err(DocError::UnsupportedSchemaVersion {
                found: *schema_version,
                expected: SCHEMA_VERSION,
            });
        }

        if title.trim().is_empty() {
            return Err(DocError::InvalidProjectName {
                name: title.clone(),
                reason: "project title cannot be empty or whitespace",
            });
        }

        if title.contains('\0') {
            return Err(DocError::InvalidProjectName {
                name: title.clone(),
                reason: "project title cannot contain NUL bytes",
            });
        }

        if created_at.trim().is_empty() {
            return Err(DocError::InvalidField {
                field: "created_at",
                reason: "timestamp cannot be empty",
            });
        }

        if updated_at.trim().is_empty() {
            return Err(DocError::InvalidField {
                field: "updated_at",
                reason: "timestamp cannot be empty",
            });
        }

        for (key, item) in media {
            if key != &item.id {
                return Err(DocError::InvalidField {
                    field: "media",
                    reason: "media map key must match SmartMedia.id",
                });
            }
            item.validate()?;
        }

        for (key, comp) in compositions {
            if key != &comp.id {
                return Err(DocError::InvalidField {
                    field: "compositions",
                    reason: "compositions map key must match Composition.id",
                });
            }
            comp.validate(media)?;
        }

        for (key, deliv) in deliverables {
            if key != &deliv.id {
                return Err(DocError::InvalidField {
                    field: "deliverables",
                    reason: "deliverables map key must match Deliverable.id",
                });
            }
            deliv.validate(compositions)?;
        }

        let _ = ext;
        Ok(())
    }

    /// Serializes this `Project` as pretty-printed JSON with stable key ordering and a trailing newline.
    pub fn to_json_pretty(&self) -> Result<String, DocError> {
        self.validate()?;
        let mut rendered = serde_json::to_string_pretty(self)
            .map_err(|source| DocError::MalformedJson { source })?;
        rendered.push('\n');
        Ok(rendered)
    }

    /// Parses a `Project` from untrusted bytes using [`ParseLimits::default`].
    pub fn from_json_bytes(bytes: &[u8]) -> Result<Self, DocError> {
        Self::from_json_bytes_with_limits(bytes, ParseLimits::default())
    }

    /// Parses a `Project` from untrusted bytes after enforcing pre-decode size and depth bounds.
    pub fn from_json_bytes_with_limits(
        bytes: &[u8],
        limits: ParseLimits,
    ) -> Result<Self, DocError> {
        if bytes.len() > limits.max_bytes {
            return Err(DocError::FileTooLarge {
                actual: bytes.len() as u64,
                max: limits.max_bytes,
            });
        }

        validate_json_depth(bytes, limits.max_depth)?;

        let text = std::str::from_utf8(bytes).map_err(|source| DocError::InvalidUtf8 { source })?;
        let project: Self =
            serde_json::from_str(text).map_err(|source| DocError::MalformedJson { source })?;
        project.validate()?;
        Ok(project)
    }

    /// Parses a `Project` from an untrusted UTF-8 string using [`ParseLimits::default`].
    pub fn from_json_str(input: &str) -> Result<Self, DocError> {
        Self::from_json_bytes(input.as_bytes())
    }

    /// Parses a `Project` from an untrusted UTF-8 string with explicit [`ParseLimits`].
    pub fn from_json_str_with_limits(input: &str, limits: ParseLimits) -> Result<Self, DocError> {
        Self::from_json_bytes_with_limits(input.as_bytes(), limits)
    }
}

/// Initializes a new Zonda Project inside `dir` (creating `dir`, `zonda.json`, `.zonda/`, and `.gitignore`).
pub fn init_project_in_dir(
    dir: &Path,
    title: &str,
    timestamp: &str,
) -> Result<(PathBuf, Project), DocError> {
    validate_no_traversal(dir)?;
    let project = Project::new(title, timestamp)?;

    let canonical_dir = if dir.exists() {
        let meta = fs::metadata(dir).map_err(|source| DocError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
        if !meta.is_dir() {
            return Err(DocError::NotADirectory {
                path: dir.to_path_buf(),
            });
        }
        let canonical = fs::canonicalize(dir).map_err(|source| DocError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
        if verify_existing_child_within_root(&canonical, PROJECT_FILE_NAME)?.is_some() {
            return Err(DocError::ProjectAlreadyExists { path: canonical });
        }
        canonical
    } else {
        fs::create_dir_all(dir).map_err(|source| DocError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
        fs::canonicalize(dir).map_err(|source| DocError::Io {
            path: dir.to_path_buf(),
            source,
        })?
    };

    ensure_internals_dir(&canonical_dir)?;
    ensure_gitignore_excludes_internals(&canonical_dir)?;
    let _ = save_project_dir_canonical(&canonical_dir, &project)?;

    Ok((canonical_dir, project))
}

/// Initializes a new Zonda Project named `name` strictly inside `projects_root/<name>`.
pub fn init_project_in_root(
    projects_root: &Path,
    name: &str,
    timestamp: &str,
) -> Result<(PathBuf, Project), DocError> {
    let valid_name = validate_project_name(name)?;
    validate_no_traversal(projects_root)?;

    fs::create_dir_all(projects_root).map_err(|source| DocError::Io {
        path: projects_root.to_path_buf(),
        source,
    })?;
    let canonical_root = fs::canonicalize(projects_root).map_err(|source| DocError::Io {
        path: projects_root.to_path_buf(),
        source,
    })?;

    // If `<projects_root>/<name>` already exists (e.g. a symlink), reject escape before touching it.
    let _ = verify_existing_child_within_root(&canonical_root, valid_name)?;

    let target_dir = canonical_root.join(valid_name);
    let (canonical_dir, project) = init_project_in_dir(&target_dir, valid_name, timestamp)?;
    if !canonical_dir.starts_with(&canonical_root) {
        return Err(DocError::PathTraversal { path: target_dir });
    }

    Ok((canonical_dir, project))
}

/// Validates, loads, and returns `(canonical_dir, Project)` from an existing project folder
/// using [`ParseLimits::default`].
pub fn load_project_dir(dir: &Path) -> Result<(PathBuf, Project), DocError> {
    load_project_dir_with_limits(dir, ParseLimits::default())
}

/// Validates, loads, and returns `(canonical_dir, Project)` from an existing project folder
/// using explicit [`ParseLimits`].
pub fn load_project_dir_with_limits(
    dir: &Path,
    limits: ParseLimits,
) -> Result<(PathBuf, Project), DocError> {
    validate_no_traversal(dir)?;

    let canonical_dir = fs::canonicalize(dir).map_err(|source| DocError::Io {
        path: dir.to_path_buf(),
        source,
    })?;
    if !canonical_dir.is_dir() {
        return Err(DocError::NotADirectory {
            path: canonical_dir,
        });
    }

    let Some(json_path) = verify_existing_child_within_root(&canonical_dir, PROJECT_FILE_NAME)?
    else {
        return Err(DocError::MissingProjectFile {
            path: canonical_dir.join(PROJECT_FILE_NAME),
        });
    };
    if !json_path.is_file() {
        return Err(DocError::MissingProjectFile { path: json_path });
    }

    let bytes = read_bounded_file(&json_path, limits)?;
    let project = Project::from_json_bytes_with_limits(&bytes, limits)?;
    ensure_internals_dir(&canonical_dir)?;

    Ok((canonical_dir, project))
}

/// Atomically saves `project` to `<dir>/zonda.json` without mutating any fields.
pub fn save_project_dir(dir: &Path, project: &Project) -> Result<PathBuf, DocError> {
    validate_no_traversal(dir)?;
    let canonical_dir = fs::canonicalize(dir).map_err(|source| DocError::Io {
        path: dir.to_path_buf(),
        source,
    })?;
    if !canonical_dir.is_dir() {
        return Err(DocError::NotADirectory {
            path: canonical_dir,
        });
    }
    save_project_dir_canonical(&canonical_dir, project)
}

fn save_project_dir_canonical(
    canonical_dir: &Path,
    project: &Project,
) -> Result<PathBuf, DocError> {
    let _ = verify_existing_child_within_root(canonical_dir, PROJECT_FILE_NAME)?;
    let json = project.to_json_pretty()?;
    write_atomic(canonical_dir, PROJECT_FILE_NAME, json.as_bytes())
}

fn ensure_internals_dir(canonical_dir: &Path) -> Result<(), DocError> {
    match verify_existing_child_within_root(canonical_dir, INTERNALS_DIR_NAME)? {
        Some(existing) => {
            if !existing.is_dir() {
                return Err(DocError::NotADirectory { path: existing });
            }
            Ok(())
        }
        None => {
            let internals = canonical_dir.join(INTERNALS_DIR_NAME);
            fs::create_dir(&internals).map_err(|source| DocError::Io {
                path: internals,
                source,
            })
        }
    }
}

fn ensure_gitignore_excludes_internals(canonical_dir: &Path) -> Result<(), DocError> {
    let existing = verify_existing_child_within_root(canonical_dir, GITIGNORE_FILE_NAME)?;
    let updated_content = match existing {
        Some(path) => {
            let raw = read_bounded_file(&path, ParseLimits::default())?;
            let text =
                std::str::from_utf8(&raw).map_err(|source| DocError::InvalidUtf8 { source })?;
            if text
                .lines()
                .any(|line| matches!(line.trim(), ".zonda/" | ".zonda"))
            {
                return Ok(());
            }
            let mut content = String::from(text);
            if !content.is_empty() && !content.ends_with('\n') {
                content.push('\n');
            }
            content.push_str(GITIGNORE_INTERNALS_ENTRY);
            content.push('\n');
            content
        }
        None => format!("{GITIGNORE_INTERNALS_ENTRY}\n"),
    };

    let _ = write_atomic(
        canonical_dir,
        GITIGNORE_FILE_NAME,
        updated_content.as_bytes(),
    )?;
    Ok(())
}

/// Atomically writes `bytes` to `dir/<file_name>` using a unique temporary file and rename.
pub fn write_atomic(dir: &Path, file_name: &str, bytes: &[u8]) -> Result<PathBuf, DocError> {
    let pid = std::process::id();
    let seq = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_path = dir.join(format!(".{file_name}.tmp.{pid}.{seq}"));
    let target_path = dir.join(file_name);

    let write_result = (|| -> Result<(), std::io::Error> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(source) = write_result {
        let _ = fs::remove_file(&tmp_path);
        return Err(DocError::Io {
            path: tmp_path,
            source,
        });
    }

    if let Err(source) = fs::rename(&tmp_path, &target_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(DocError::Io {
            path: target_path,
            source,
        });
    }

    Ok(target_path)
}
