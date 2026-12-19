use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use zonda_doc::{
    DocError, ParseLimits, read_bounded_file, validate_json_depth, validate_no_traversal,
    verify_existing_child_within_root, write_atomic,
};

use crate::error::DaemonError;

pub const REGISTRY_FILE_NAME: &str = "projects.json";
pub const REGISTRY_SCHEMA_VERSION: u32 = 1;

/// One recent-project record stored in `~/.config/zonda/projects.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistryEntry {
    pub path: String,
    pub title: String,
    pub last_opened: String,
}

impl RegistryEntry {
    fn validate(&self) -> Result<(), DaemonError> {
        let Self {
            path,
            title,
            last_opened,
        } = self;

        if path.trim().is_empty() {
            return Err(DaemonError::InvalidRegistryEntry {
                field: "path",
                reason: "entry path cannot be empty",
            });
        }
        if title.trim().is_empty() {
            return Err(DaemonError::InvalidRegistryEntry {
                field: "title",
                reason: "entry title cannot be empty",
            });
        }
        if last_opened.trim().is_empty() {
            return Err(DaemonError::InvalidRegistryEntry {
                field: "last_opened",
                reason: "entry timestamp cannot be empty",
            });
        }
        Ok(())
    }
}

/// Hybrid Project registry listing recently created or opened Zonda Projects.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectRegistry {
    pub schema_version: u32,
    pub projects: Vec<RegistryEntry>,
}

impl ProjectRegistry {
    pub fn empty() -> Self {
        Self {
            schema_version: REGISTRY_SCHEMA_VERSION,
            projects: Vec::new(),
        }
    }

    pub fn validate(&self) -> Result<(), DaemonError> {
        let Self {
            schema_version,
            projects,
        } = self;

        if *schema_version != REGISTRY_SCHEMA_VERSION {
            return Err(DaemonError::UnsupportedRegistryVersion {
                found: *schema_version,
                expected: REGISTRY_SCHEMA_VERSION,
            });
        }

        for entry in projects {
            entry.validate()?;
        }

        Ok(())
    }

    /// Loads `projects.json` from `config_dir` with pre-decode size and depth bounds.
    /// Returns an empty registry if `config_dir` or `projects.json` does not yet exist.
    pub fn load(config_dir: &Path) -> Result<Self, DaemonError> {
        Self::load_with_limits(config_dir, ParseLimits::default())
    }

    pub fn load_with_limits(config_dir: &Path, limits: ParseLimits) -> Result<Self, DaemonError> {
        validate_no_traversal(config_dir)?;

        if !config_dir.exists() {
            return Ok(Self::empty());
        }

        let canonical_cfg = fs::canonicalize(config_dir).map_err(|source| DaemonError::Io {
            path: config_dir.to_path_buf(),
            source,
        })?;
        if !canonical_cfg.is_dir() {
            return Err(DaemonError::Doc(DocError::NotADirectory {
                path: canonical_cfg,
            }));
        }

        let Some(registry_path) =
            verify_existing_child_within_root(&canonical_cfg, REGISTRY_FILE_NAME)?
        else {
            return Ok(Self::empty());
        };
        if !registry_path.is_file() {
            return Err(DaemonError::NotAFile {
                path: registry_path,
            });
        }

        let bytes = read_bounded_file(&registry_path, limits)?;
        validate_json_depth(&bytes, limits.max_depth)?;

        let text = std::str::from_utf8(&bytes)
            .map_err(|source| DaemonError::InvalidUtf8 { source })?;
        let registry: Self = serde_json::from_str(text)
            .map_err(|source| DaemonError::MalformedJson { source })?;
        registry.validate()?;
        Ok(registry)
    }

    /// Looks up a registered Project entry by its canonical path.
    pub fn find_by_path(&self, canonical_path: &Path) -> Option<&RegistryEntry> {
        let path_str = canonical_path.to_string_lossy();
        self.projects.iter().find(|entry| entry.path == path_str)
    }

    /// Inserts or refreshes a recent project entry at the front (most recently opened first).
    pub fn record_opened(&mut self, canonical_path: &Path, title: &str, timestamp: &str) {
        let path_str = canonical_path.to_string_lossy().into_owned();
        self.projects.retain(|entry| entry.path != path_str);
        self.projects.insert(
            0,
            RegistryEntry {
                path: path_str,
                title: title.to_string(),
                last_opened: timestamp.to_string(),
            },
        );
    }

    /// Removes every entry matching `canonical_path`, returning the first removed entry if present.
    pub fn remove_project(&mut self, canonical_path: &Path) -> Option<RegistryEntry> {
        let path_str = canonical_path.to_string_lossy();
        let pos = self
            .projects
            .iter()
            .position(|entry| entry.path == path_str)?;
        let removed = self.projects.remove(pos);
        self.projects.retain(|entry| entry.path != path_str);
        Some(removed)
    }

    /// Atomically persists the registry to `<config_dir>/projects.json`.
    pub fn save(&self, config_dir: &Path) -> Result<PathBuf, DaemonError> {
        validate_no_traversal(config_dir)?;
        self.validate()?;

        fs::create_dir_all(config_dir).map_err(|source| DaemonError::Io {
            path: config_dir.to_path_buf(),
            source,
        })?;
        let canonical_cfg = fs::canonicalize(config_dir).map_err(|source| DaemonError::Io {
            path: config_dir.to_path_buf(),
            source,
        })?;
        if !canonical_cfg.is_dir() {
            return Err(DaemonError::Doc(DocError::NotADirectory {
                path: canonical_cfg,
            }));
        }

        if let Some(existing) =
            verify_existing_child_within_root(&canonical_cfg, REGISTRY_FILE_NAME)?
            && !existing.is_file()
        {
            return Err(DaemonError::NotAFile { path: existing });
        }

        let mut rendered = serde_json::to_string_pretty(self)
            .map_err(|source| DaemonError::MalformedJson { source })?;
        rendered.push('\n');

        let saved = write_atomic(&canonical_cfg, REGISTRY_FILE_NAME, rendered.as_bytes())?;
        Ok(saved)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_and_remove_project_preserve_recency_order() {
        let mut reg = ProjectRegistry::empty();
        reg.record_opened(Path::new("/tmp/proj-a"), "Alpha", "2026-12-19T10:00:00Z");
        reg.record_opened(Path::new("/tmp/proj-b"), "Beta", "2026-12-19T10:01:00Z");

        assert_eq!(
            reg.find_by_path(Path::new("/tmp/proj-a"))
                .map(|e| e.title.as_str()),
            Some("Alpha")
        );
        let removed = reg.remove_project(Path::new("/tmp/proj-b"));
        assert_eq!(removed.as_ref().map(|e| e.title.as_str()), Some("Beta"));
        assert!(reg.find_by_path(Path::new("/tmp/proj-b")).is_none());
        assert_eq!(reg.projects.len(), 1);
        assert_eq!(reg.projects[0].title, "Alpha");

        // Duplicate entries (e.g. hand-edited projects.json) are all cleared on removal.
        reg.projects.push(RegistryEntry {
            path: "/tmp/proj-a".to_string(),
            title: "Alpha Duplicate".to_string(),
            last_opened: "2026-12-19T09:00:00Z".to_string(),
        });
        assert_eq!(reg.projects.len(), 2);
        let removed_a = reg.remove_project(Path::new("/tmp/proj-a"));
        assert_eq!(removed_a.as_ref().map(|e| e.title.as_str()), Some("Alpha"));
        assert!(reg.projects.is_empty());
    }
}
