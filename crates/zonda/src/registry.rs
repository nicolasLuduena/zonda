use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use zonda_doc::{
    DocError, ParseLimits, read_bounded_file, validate_json_depth, validate_no_traversal,
    verify_existing_child_within_root, write_atomic,
};
use zonda_engine::EngineError;
use zonda_media::MediaError;
use zonda_proto::ProtoError;
use zonda_render::RenderError;
use zonda_time::TimeError;

pub const REGISTRY_FILE_NAME: &str = "projects.json";
pub const REGISTRY_SCHEMA_VERSION: u32 = 1;

/// Structured errors for the Hybrid Project registry and CLI.
#[derive(Debug, thiserror::Error)]
pub enum CliError {
    #[error(transparent)]
    Doc(#[from] DocError),

    #[error(transparent)]
    Proto(#[from] ProtoError),

    #[error(transparent)]
    Engine(#[from] EngineError),

    #[error(transparent)]
    Render(#[from] RenderError),

    #[error(transparent)]
    Media(#[from] MediaError),

    #[error(transparent)]
    Time(#[from] TimeError),

    #[error("missing transaction input; pass --file <path> or --inline <json>")]
    MissingTransactionInput,

    #[error("missing export format flag; pass one of --png, --jpg, --webp, or --pdf")]
    MissingExportFormat,

    #[error("multiple export format flags specified; pass exactly one of --png, --jpg, --webp, or --pdf")]
    MultipleExportFormats,

    #[error("project defines no deliverables to export")]
    NoDeliverables,

    #[error("project defines {count} deliverables; pass --deliverable <id>")]
    AmbiguousDeliverable { count: usize },

    #[error("project defines no compositions to render")]
    NoCompositions,

    #[error("project defines {count} compositions; pass --composition <id> or --deliverable <id>")]
    AmbiguousComposition { count: usize },

    #[error("cannot specify both --composition and --deliverable")]
    ConflictingRenderTarget,

    #[error("smart media id `{id}` already exists in zonda.json")]
    DuplicateMediaId { id: String },

    #[error("unable to determine default home directory; pass --config-dir / --projects-dir")]
    MissingHomeDir,

    #[error("unsupported projects.json schema_version {found} (expected {expected})")]
    UnsupportedRegistryVersion { found: u32, expected: u32 },

    #[error("invalid registry entry field `{field}`: {reason}")]
    InvalidRegistryEntry {
        field: &'static str,
        reason: &'static str,
    },

    #[error("invalid UTF-8 in projects.json: {source}")]
    InvalidRegistryUtf8 { source: std::str::Utf8Error },

    #[error("malformed projects.json: {source}")]
    MalformedRegistryJson { source: serde_json::Error },

    #[error("expected a regular file at {}", path.display())]
    NotAFile { path: PathBuf },

    #[error("I/O error at {}: {source}", path.display())]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
}

/// One recent-project record stored in `~/.config/zonda/projects.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistryEntry {
    pub path: String,
    pub title: String,
    pub last_opened: String,
}

impl RegistryEntry {
    fn validate(&self) -> Result<(), CliError> {
        let Self {
            path,
            title,
            last_opened,
        } = self;

        if path.trim().is_empty() {
            return Err(CliError::InvalidRegistryEntry {
                field: "path",
                reason: "entry path cannot be empty",
            });
        }
        if title.trim().is_empty() {
            return Err(CliError::InvalidRegistryEntry {
                field: "title",
                reason: "entry title cannot be empty",
            });
        }
        if last_opened.trim().is_empty() {
            return Err(CliError::InvalidRegistryEntry {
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

    fn validate(&self) -> Result<(), CliError> {
        let Self {
            schema_version,
            projects,
        } = self;

        if *schema_version != REGISTRY_SCHEMA_VERSION {
            return Err(CliError::UnsupportedRegistryVersion {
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
    pub fn load(config_dir: &Path) -> Result<Self, CliError> {
        Self::load_with_limits(config_dir, ParseLimits::default())
    }

    pub fn load_with_limits(config_dir: &Path, limits: ParseLimits) -> Result<Self, CliError> {
        validate_no_traversal(config_dir)?;

        if !config_dir.exists() {
            return Ok(Self::empty());
        }

        let canonical_cfg = fs::canonicalize(config_dir).map_err(|source| CliError::Io {
            path: config_dir.to_path_buf(),
            source,
        })?;
        if !canonical_cfg.is_dir() {
            return Err(CliError::Doc(DocError::NotADirectory {
                path: canonical_cfg,
            }));
        }

        let Some(registry_path) =
            verify_existing_child_within_root(&canonical_cfg, REGISTRY_FILE_NAME)?
        else {
            return Ok(Self::empty());
        };
        if !registry_path.is_file() {
            return Err(CliError::NotAFile {
                path: registry_path,
            });
        }

        let bytes = read_bounded_file(&registry_path, limits)?;
        validate_json_depth(&bytes, limits.max_depth)?;

        let text = std::str::from_utf8(&bytes)
            .map_err(|source| CliError::InvalidRegistryUtf8 { source })?;
        let registry: Self = serde_json::from_str(text)
            .map_err(|source| CliError::MalformedRegistryJson { source })?;
        registry.validate()?;
        Ok(registry)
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

    /// Atomically persists the registry to `<config_dir>/projects.json`.
    pub fn save(&self, config_dir: &Path) -> Result<PathBuf, CliError> {
        validate_no_traversal(config_dir)?;
        self.validate()?;

        fs::create_dir_all(config_dir).map_err(|source| CliError::Io {
            path: config_dir.to_path_buf(),
            source,
        })?;
        let canonical_cfg = fs::canonicalize(config_dir).map_err(|source| CliError::Io {
            path: config_dir.to_path_buf(),
            source,
        })?;
        if !canonical_cfg.is_dir() {
            return Err(CliError::Doc(DocError::NotADirectory {
                path: canonical_cfg,
            }));
        }

        if let Some(existing) =
            verify_existing_child_within_root(&canonical_cfg, REGISTRY_FILE_NAME)?
            && !existing.is_file()
        {
            return Err(CliError::NotAFile { path: existing });
        }

        let mut rendered = serde_json::to_string_pretty(self)
            .map_err(|source| CliError::MalformedRegistryJson { source })?;
        rendered.push('\n');

        let saved = write_atomic(&canonical_cfg, REGISTRY_FILE_NAME, rendered.as_bytes())?;
        Ok(saved)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn record_opened_deduplicates_and_moves_to_front() {
        let mut reg = ProjectRegistry::empty();
        reg.record_opened(Path::new("/a"), "Alpha", "2026-12-15T01:00:00Z");
        reg.record_opened(Path::new("/b"), "Beta", "2026-12-15T02:00:00Z");
        reg.record_opened(Path::new("/a"), "Alpha", "2026-12-15T03:00:00Z");

        assert_eq!(reg.projects.len(), 2);
        assert_eq!(reg.projects[0].path, "/a");
        assert_eq!(reg.projects[0].last_opened, "2026-12-15T03:00:00Z");
        assert_eq!(reg.projects[1].path, "/b");
    }

    #[test]
    fn registry_roundtrip_is_deterministic_with_trailing_newline() {
        let tmp = TempDir::new().expect("tempdir");
        let mut reg = ProjectRegistry::empty();
        reg.record_opened(Path::new("/work/cut"), "Cut 1", "2026-12-15T05:00:00Z");
        let saved = reg.save(tmp.path()).expect("save");
        let raw = fs::read_to_string(&saved).expect("read");
        assert!(raw.ends_with('\n'));

        let loaded = ProjectRegistry::load(tmp.path()).expect("load");
        assert_eq!(loaded, reg);
    }
}
