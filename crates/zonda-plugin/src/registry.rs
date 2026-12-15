use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use zonda_doc::{
    DocError, ParseLimits, read_bounded_file, validate_no_traversal,
    verify_existing_child_within_root,
};
use zonda_proto::{Command, Transaction};

use crate::builtin::builtin_platform_presets_manifest;
use crate::error::PluginError;
use crate::manifest::{PlatformPreset, PluginManifest, PluginParseLimits};

/// Standard plugins directory name under `<config_dir>/plugins/` and `<project>/plugins/`.
pub const PLUGINS_DIR_NAME: &str = "plugins";

/// Standard manifest filename inside a plugin pack subdirectory (`<plugins>/<pack>/plugin.json`).
pub const PLUGIN_MANIFEST_FILE_NAME: &str = "plugin.json";

/// Discovery tier from which a plugin or preset was loaded (ordered lowest to highest precedence).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginSource {
    BuiltIn,
    Global,
    ProjectLocal,
}

/// Machine-readable classification for non-fatal untrusted plugin manifest warnings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginWarningCode {
    ManifestTooLarge,
    NestingTooDeep,
    MalformedManifest,
    InvalidManifest,
    PathTraversal,
    TooManyFiles,
    IoError,
}

/// Structured warning emitted when an untrusted global or project-local plugin manifest is rejected.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginWarning {
    pub source: PluginSource,
    pub path: String,
    pub code: PluginWarningCode,
    pub message: String,
}

/// Registered declarative plugin manifest paired with its winning discovery tier.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LoadedPlugin {
    pub manifest: PluginManifest,
    pub source: PluginSource,
    #[serde(default)]
    pub manifest_path: Option<String>,
}

/// Resolved Platform Preset entry paired with its owning plugin ID and winning discovery tier.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResolvedPlatformPreset {
    pub preset: PlatformPreset,
    pub plugin_id: String,
    pub source: PluginSource,
}

/// Declarative Plugin registry holding merged Built-in -> Global -> Project-local packs and warnings.
#[derive(Debug, Clone, PartialEq)]
pub struct PluginRegistry {
    plugins: BTreeMap<String, LoadedPlugin>,
    platform_presets: BTreeMap<String, ResolvedPlatformPreset>,
    warnings: Vec<PluginWarning>,
}

impl PluginRegistry {
    /// Discovers declarative plugins across built-in, optional global (`<config_dir>/plugins/`),
    /// and optional project-local (`<project_dir>/plugins/`) tiers using [`PluginParseLimits::default`].
    pub fn discover(
        global_config_dir: Option<&Path>,
        project_dir: Option<&Path>,
    ) -> Result<Self, PluginError> {
        Self::discover_with_limits(global_config_dir, project_dir, PluginParseLimits::default())
    }

    /// Discovers declarative plugins with explicit pre-decode resource [`PluginParseLimits`].
    ///
    /// Explicit path traversal (`..`) in `global_config_dir` or `project_dir` returns `Err`.
    /// Untrusted or malformed plugin files inside discovered `plugins/` directories emit structured
    /// [`PluginWarning`] entries and are skipped without panicking or failing discovery.
    pub fn discover_with_limits(
        global_config_dir: Option<&Path>,
        project_dir: Option<&Path>,
        limits: PluginParseLimits,
    ) -> Result<Self, PluginError> {
        if let Some(dir) = global_config_dir {
            validate_no_traversal(dir).map_err(|_| PluginError::PathTraversal {
                path: dir.to_path_buf(),
            })?;
        }
        if let Some(dir) = project_dir {
            validate_no_traversal(dir).map_err(|_| PluginError::PathTraversal {
                path: dir.to_path_buf(),
            })?;
        }

        let mut registry = Self {
            plugins: BTreeMap::new(),
            platform_presets: BTreeMap::new(),
            warnings: Vec::new(),
        };

        // 1. Built-in packs (lowest precedence).
        let builtin_manifest = builtin_platform_presets_manifest();
        builtin_manifest.validate()?;
        registry.register_manifest(builtin_manifest, PluginSource::BuiltIn, None);

        // 2. Global user plugins (`~/.config/zonda/plugins/`).
        if let Some(cfg_dir) = global_config_dir {
            registry.scan_parent_plugins_dir(cfg_dir, PluginSource::Global, limits);
        }

        // 3. Project-local plugins (`<project>/plugins/`, highest precedence).
        if let Some(proj_dir) = project_dir {
            registry.scan_parent_plugins_dir(proj_dir, PluginSource::ProjectLocal, limits);
        }

        Ok(registry)
    }

    /// Returns all active plugins sorted deterministically by plugin ID.
    pub fn plugins(&self) -> Vec<&LoadedPlugin> {
        self.plugins.values().collect()
    }

    /// Looks up an active plugin by ID.
    pub fn plugin(&self, id: &str) -> Option<&LoadedPlugin> {
        self.plugins.get(id)
    }

    /// Returns all active Platform Presets sorted deterministically by preset ID.
    pub fn platform_presets(&self) -> Vec<&ResolvedPlatformPreset> {
        self.platform_presets.values().collect()
    }

    /// Looks up an active Platform Preset by ID.
    pub fn platform_preset(&self, id: &str) -> Option<&ResolvedPlatformPreset> {
        self.platform_presets.get(id)
    }

    /// Returns structured warnings emitted while loading untrusted global or project-local manifests.
    pub fn warnings(&self) -> &[PluginWarning] {
        &self.warnings
    }

    /// Emits typed `zonda-proto` Commands applying `preset_id` to `composition_id` without
    /// mutating `zonda-doc` directly (ADR-0001).
    pub fn apply_platform_preset_commands(
        &self,
        preset_id: &str,
        composition_id: &str,
    ) -> Result<Vec<Command>, PluginError> {
        let resolved =
            self.platform_presets
                .get(preset_id)
                .ok_or_else(|| PluginError::PresetNotFound {
                    preset_id: preset_id.to_string(),
                })?;
        resolved
            .preset
            .apply_commands(&resolved.plugin_id, composition_id)
    }

    /// Builds a validated atomic `zonda-proto` [`Transaction`] applying `preset_id` to `composition_id`.
    pub fn build_apply_platform_preset_transaction(
        &self,
        preset_id: &str,
        composition_id: &str,
    ) -> Result<Transaction, PluginError> {
        let resolved =
            self.platform_presets
                .get(preset_id)
                .ok_or_else(|| PluginError::PresetNotFound {
                    preset_id: preset_id.to_string(),
                })?;
        let commands = resolved
            .preset
            .apply_commands(&resolved.plugin_id, composition_id)?;
        let label = format!("Apply Platform Preset {}", resolved.preset.id);
        let tx = Transaction::new(label, commands)?;
        Ok(tx)
    }

    fn register_manifest(
        &mut self,
        manifest: PluginManifest,
        source: PluginSource,
        manifest_path: Option<String>,
    ) {
        let plugin_id = manifest.id.clone();

        // If a higher tier replaces a plugin with the same plugin_id, clear any stale presets
        // previously contributed by that replaced plugin_id before registering its new presets.
        if let Some(previous) = self.plugins.get(&plugin_id) {
            for old_preset in &previous.manifest.platform_presets {
                let owned_by_prev = self
                    .platform_presets
                    .get(&old_preset.id)
                    .is_some_and(|entry| entry.plugin_id == plugin_id);
                if owned_by_prev {
                    let _ = self.platform_presets.remove(&old_preset.id);
                }
            }
        }

        for preset in &manifest.platform_presets {
            self.platform_presets.insert(
                preset.id.clone(),
                ResolvedPlatformPreset {
                    preset: preset.clone(),
                    plugin_id: plugin_id.clone(),
                    source,
                },
            );
        }

        self.plugins.insert(
            plugin_id,
            LoadedPlugin {
                manifest,
                source,
                manifest_path,
            },
        );
    }

    fn scan_parent_plugins_dir(
        &mut self,
        parent_dir: &Path,
        source: PluginSource,
        limits: PluginParseLimits,
    ) {
        let canonical_parent = match fs::canonicalize(parent_dir) {
            Ok(path) => path,
            Err(err) if err.kind() == ErrorKind::NotFound => return,
            Err(err) => {
                self.warnings.push(PluginWarning {
                    source,
                    path: parent_dir.to_string_lossy().into_owned(),
                    code: PluginWarningCode::IoError,
                    message: format!("failed to canonicalize plugin parent directory: {err}"),
                });
                return;
            }
        };

        if !canonical_parent.is_dir() {
            self.warnings.push(PluginWarning {
                source,
                path: canonical_parent.to_string_lossy().into_owned(),
                code: PluginWarningCode::InvalidManifest,
                message: "plugin parent path is not a directory".to_string(),
            });
            return;
        }

        let plugins_root =
            match verify_existing_child_within_root(&canonical_parent, PLUGINS_DIR_NAME) {
                Ok(Some(path)) => path,
                Ok(None) => return,
                Err(DocError::PathTraversal { path }) => {
                    self.warnings.push(PluginWarning {
                        source,
                        path: path.to_string_lossy().into_owned(),
                        code: PluginWarningCode::PathTraversal,
                        message: "plugins directory escapes root boundary via symlink".to_string(),
                    });
                    return;
                }
                Err(err) => {
                    self.warnings.push(PluginWarning {
                        source,
                        path: canonical_parent
                            .join(PLUGINS_DIR_NAME)
                            .to_string_lossy()
                            .into_owned(),
                        code: PluginWarningCode::IoError,
                        message: err.to_string(),
                    });
                    return;
                }
            };

        if !plugins_root.is_dir() {
            self.warnings.push(PluginWarning {
                source,
                path: plugins_root.to_string_lossy().into_owned(),
                code: PluginWarningCode::InvalidManifest,
                message: "plugins path exists but is not a directory".to_string(),
            });
            return;
        }

        let read_dir = match fs::read_dir(&plugins_root) {
            Ok(entries) => entries,
            Err(err) => {
                self.warnings.push(PluginWarning {
                    source,
                    path: plugins_root.to_string_lossy().into_owned(),
                    code: PluginWarningCode::IoError,
                    message: format!("failed to read plugins directory: {err}"),
                });
                return;
            }
        };

        let read_cap = limits.max_files.saturating_mul(4).max(1);
        let mut entries: Vec<(String, PathBuf)> = Vec::new();
        let mut dir_truncated = false;
        for item in read_dir {
            if entries.len() >= read_cap {
                dir_truncated = true;
                break;
            }
            match item {
                Ok(entry) => {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    entries.push((name, entry.path()));
                }
                Err(err) => {
                    self.warnings.push(PluginWarning {
                        source,
                        path: plugins_root.to_string_lossy().into_owned(),
                        code: PluginWarningCode::IoError,
                        message: format!("failed to read plugin directory entry: {err}"),
                    });
                }
            }
        }
        entries.sort_by(|a, b| a.0.cmp(&b.0));

        let mut scanned: usize = 0;
        let mut emitted_too_many = false;
        for (entry_name, entry_path) in entries {
            if scanned >= limits.max_files {
                self.warnings.push(PluginWarning {
                    source,
                    path: plugins_root.to_string_lossy().into_owned(),
                    code: PluginWarningCode::TooManyFiles,
                    message: format!(
                        "plugins directory exceeded maximum scanned entry limit ({})",
                        limits.max_files
                    ),
                });
                emitted_too_many = true;
                break;
            }
            scanned = scanned.saturating_add(1);

            let canonical_entry = match fs::canonicalize(&entry_path) {
                Ok(path) => path,
                Err(err) if err.kind() == ErrorKind::NotFound => {
                    // Broken symlink or vanished entry.
                    self.warnings.push(PluginWarning {
                        source,
                        path: entry_path.to_string_lossy().into_owned(),
                        code: PluginWarningCode::PathTraversal,
                        message: "dangling symlink or unreadable plugin entry rejected".to_string(),
                    });
                    continue;
                }
                Err(err) => {
                    self.warnings.push(PluginWarning {
                        source,
                        path: entry_path.to_string_lossy().into_owned(),
                        code: PluginWarningCode::IoError,
                        message: format!("failed to resolve plugin entry `{entry_name}`: {err}"),
                    });
                    continue;
                }
            };

            if !canonical_entry.starts_with(&plugins_root) {
                self.warnings.push(PluginWarning {
                    source,
                    path: entry_path.to_string_lossy().into_owned(),
                    code: PluginWarningCode::PathTraversal,
                    message: "plugin entry escapes plugins root via symlink".to_string(),
                });
                continue;
            }

            if canonical_entry.is_file() {
                let is_json = canonical_entry
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("json"));
                if is_json {
                    self.load_manifest_file(&canonical_entry, source, limits);
                }
            } else if canonical_entry.is_dir() {
                match verify_existing_child_within_root(&canonical_entry, PLUGIN_MANIFEST_FILE_NAME)
                {
                    Ok(Some(manifest_path)) => {
                        if !manifest_path.starts_with(&plugins_root) {
                            self.warnings.push(PluginWarning {
                                source,
                                path: canonical_entry
                                    .join(PLUGIN_MANIFEST_FILE_NAME)
                                    .to_string_lossy()
                                    .into_owned(),
                                code: PluginWarningCode::PathTraversal,
                                message: "plugin.json escapes plugins root via symlink".to_string(),
                            });
                            continue;
                        }
                        if manifest_path.is_file() {
                            self.load_manifest_file(&manifest_path, source, limits);
                        } else {
                            self.warnings.push(PluginWarning {
                                source,
                                path: manifest_path.to_string_lossy().into_owned(),
                                code: PluginWarningCode::InvalidManifest,
                                message: "plugin.json is not a regular file".to_string(),
                            });
                        }
                    }
                    Ok(None) => {}
                    Err(DocError::PathTraversal { path }) => {
                        self.warnings.push(PluginWarning {
                            source,
                            path: path.to_string_lossy().into_owned(),
                            code: PluginWarningCode::PathTraversal,
                            message: "plugin.json escapes plugin directory via symlink".to_string(),
                        });
                    }
                    Err(err) => {
                        self.warnings.push(PluginWarning {
                            source,
                            path: canonical_entry
                                .join(PLUGIN_MANIFEST_FILE_NAME)
                                .to_string_lossy()
                                .into_owned(),
                            code: PluginWarningCode::IoError,
                            message: err.to_string(),
                        });
                    }
                }
            }
        }

        if dir_truncated && !emitted_too_many {
            self.warnings.push(PluginWarning {
                source,
                path: plugins_root.to_string_lossy().into_owned(),
                code: PluginWarningCode::TooManyFiles,
                message: format!(
                    "plugins directory exceeded maximum scanned entry limit ({})",
                    limits.max_files
                ),
            });
        }
    }

    fn load_manifest_file(
        &mut self,
        manifest_path: &Path,
        source: PluginSource,
        limits: PluginParseLimits,
    ) {
        let doc_limits = ParseLimits {
            max_bytes: limits.max_bytes,
            max_depth: limits.max_depth,
        };
        let bytes = match read_bounded_file(manifest_path, doc_limits) {
            Ok(bytes) => bytes,
            Err(DocError::FileTooLarge { actual, max }) => {
                self.warnings.push(PluginWarning {
                    source,
                    path: manifest_path.to_string_lossy().into_owned(),
                    code: PluginWarningCode::ManifestTooLarge,
                    message: format!(
                        "plugin manifest exceeds size limit ({actual} bytes > {max} bytes)"
                    ),
                });
                return;
            }
            Err(err) => {
                self.warnings.push(PluginWarning {
                    source,
                    path: manifest_path.to_string_lossy().into_owned(),
                    code: PluginWarningCode::IoError,
                    message: err.to_string(),
                });
                return;
            }
        };

        match PluginManifest::from_json_bytes_with_limits(&bytes, limits) {
            Ok(manifest) => {
                self.register_manifest(
                    manifest,
                    source,
                    Some(manifest_path.to_string_lossy().into_owned()),
                );
            }
            Err(err) => {
                let code = match &err {
                    PluginError::ManifestTooLarge { .. } => PluginWarningCode::ManifestTooLarge,
                    PluginError::NestingTooDeep { .. } => PluginWarningCode::NestingTooDeep,
                    PluginError::MalformedJson { .. } | PluginError::InvalidUtf8 { .. } => {
                        PluginWarningCode::MalformedManifest
                    }
                    PluginError::UnsupportedSchemaVersion { .. }
                    | PluginError::InvalidField { .. }
                    | PluginError::PresetNotFound { .. }
                    | PluginError::Proto(_) => PluginWarningCode::InvalidManifest,
                    PluginError::PathTraversal { .. } => PluginWarningCode::PathTraversal,
                    PluginError::Doc(DocError::PathTraversal { .. }) => {
                        PluginWarningCode::PathTraversal
                    }
                    PluginError::Doc(DocError::NestingTooDeep { .. }) => {
                        PluginWarningCode::NestingTooDeep
                    }
                    PluginError::Doc(DocError::FileTooLarge { .. }) => {
                        PluginWarningCode::ManifestTooLarge
                    }
                    PluginError::Doc(DocError::InvalidField { .. })
                    | PluginError::Doc(DocError::InvalidProjectName { .. }) => {
                        PluginWarningCode::InvalidManifest
                    }
                    PluginError::Doc(_) | PluginError::Io { .. } => PluginWarningCode::IoError,
                };
                self.warnings.push(PluginWarning {
                    source,
                    path: manifest_path.to_string_lossy().into_owned(),
                    code,
                    message: err.to_string(),
                });
            }
        }
    }
}
