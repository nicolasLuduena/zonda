use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use zonda_doc::{
    DocError, ParseLimits, Project, read_bounded_file, validate_json_depth, validate_no_traversal,
    verify_existing_child_within_root,
};
use zonda_proto::{Command, Transaction};

use crate::brand_kit::{
    BRAND_KIT_MANIFEST_FILE_NAME, BrandKitManifest, check_optional_logo_within_root,
};
use crate::builtin::{
    BUILTIN_BRAND_KITS_PLUGIN_ID, BUILTIN_WHISPER_PLUGIN_ID, builtin_brand_kit_manifests,
    builtin_platform_presets_manifest, builtin_whisper_media_tool_manifest,
};
use crate::error::PluginError;
use crate::manifest::{PlatformPreset, PluginManifest, PluginParseLimits};
use crate::media_tool::{MEDIA_TOOL_MANIFEST_FILE_NAME, MediaToolManifest};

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

/// Resolved external-process Media Tool entry paired with its owning plugin ID and winning tier.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResolvedMediaTool {
    pub tool: MediaToolManifest,
    pub plugin_id: String,
    pub source: PluginSource,
}

/// Resolved declarative Brand Kit pack entry paired with its owning plugin ID and winning tier.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResolvedBrandKit {
    pub brand_kit: BrandKitManifest,
    pub plugin_id: String,
    pub source: PluginSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest_path: Option<String>,
}

/// Declarative Plugin registry holding merged Built-in -> Global -> Project-local packs and warnings.
#[derive(Debug, Clone, PartialEq)]
pub struct PluginRegistry {
    plugins: BTreeMap<String, LoadedPlugin>,
    platform_presets: BTreeMap<String, ResolvedPlatformPreset>,
    brand_kits: BTreeMap<String, ResolvedBrandKit>,
    media_tools: BTreeMap<String, ResolvedMediaTool>,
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
            brand_kits: BTreeMap::new(),
            media_tools: BTreeMap::new(),
            warnings: Vec::new(),
        };

        // 1. Built-in packs (lowest precedence).
        let builtin_manifest = builtin_platform_presets_manifest();
        builtin_manifest.validate()?;
        registry.register_manifest(builtin_manifest, PluginSource::BuiltIn, None);

        for kit in builtin_brand_kit_manifests() {
            kit.validate()?;
            registry.register_brand_kit(
                kit,
                BUILTIN_BRAND_KITS_PLUGIN_ID.to_string(),
                PluginSource::BuiltIn,
                None,
            );
        }

        let builtin_whisper = builtin_whisper_media_tool_manifest();
        builtin_whisper.validate()?;
        registry.register_media_tool(
            builtin_whisper,
            BUILTIN_WHISPER_PLUGIN_ID.to_string(),
            PluginSource::BuiltIn,
        );

        // 2. Global user plugins (`~/.config/zonda/plugins/`).
        if let Some(cfg_dir) = global_config_dir {
            registry.scan_parent_plugins_dir(cfg_dir, PluginSource::Global, limits);
        }

        // 3. Project-local plugins (`<project>/plugins/`, highest precedence).
        if let Some(proj_dir) = project_dir {
            registry.scan_parent_plugins_dir(proj_dir, PluginSource::ProjectLocal, limits);
        }

        // Rebuild resolved presets from the settled winning plugins in ascending tier order so
        // replacing a plugin never deletes a lower-tier preset it had been shadowing.
        registry.rebuild_platform_presets();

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

    /// Returns all active Brand Kits sorted deterministically by Brand Kit ID.
    pub fn brand_kits(&self) -> Vec<&ResolvedBrandKit> {
        self.brand_kits.values().collect()
    }

    /// Looks up an active Brand Kit by ID.
    pub fn brand_kit(&self, id: &str) -> Option<&ResolvedBrandKit> {
        self.brand_kits.get(id)
    }

    /// Returns all active external-process Media Tools sorted deterministically by tool ID.
    pub fn media_tools(&self) -> Vec<&ResolvedMediaTool> {
        self.media_tools.values().collect()
    }

    /// Looks up an active external-process Media Tool by ID.
    pub fn media_tool(&self, id: &str) -> Option<&ResolvedMediaTool> {
        self.media_tools.get(id)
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

    /// Emits typed `zonda-proto` Commands applying `brand_kit_id` onto `project`'s generic
    /// Core `Variable`s and namespaced `ext` metadata without mutating `project` directly (ADR-0001).
    pub fn apply_brand_kit_commands(
        &self,
        brand_kit_id: &str,
        project: &Project,
    ) -> Result<Vec<Command>, PluginError> {
        let resolved =
            self.brand_kits
                .get(brand_kit_id)
                .ok_or_else(|| PluginError::BrandKitNotFound {
                    brand_kit_id: brand_kit_id.to_string(),
                })?;
        resolved
            .brand_kit
            .apply_commands(&resolved.plugin_id, project)
    }

    /// Builds a validated atomic `zonda-proto` [`Transaction`] applying `brand_kit_id` onto `project`.
    pub fn build_apply_brand_kit_transaction(
        &self,
        brand_kit_id: &str,
        project: &Project,
    ) -> Result<Transaction, PluginError> {
        let resolved =
            self.brand_kits
                .get(brand_kit_id)
                .ok_or_else(|| PluginError::BrandKitNotFound {
                    brand_kit_id: brand_kit_id.to_string(),
                })?;
        resolved
            .brand_kit
            .build_apply_transaction(&resolved.plugin_id, project)
    }

    fn register_manifest(
        &mut self,
        manifest: PluginManifest,
        source: PluginSource,
        manifest_path: Option<String>,
    ) {
        self.plugins.insert(
            manifest.id.clone(),
            LoadedPlugin {
                manifest,
                source,
                manifest_path,
            },
        );
    }

    fn register_media_tool(
        &mut self,
        tool: MediaToolManifest,
        plugin_id: String,
        source: PluginSource,
    ) {
        let should_insert = match self.media_tools.get(&tool.id) {
            Some(existing) => source >= existing.source,
            None => true,
        };
        if should_insert {
            self.media_tools.insert(
                tool.id.clone(),
                ResolvedMediaTool {
                    tool,
                    plugin_id,
                    source,
                },
            );
        }
    }

    fn register_brand_kit(
        &mut self,
        brand_kit: BrandKitManifest,
        plugin_id: String,
        source: PluginSource,
        manifest_path: Option<String>,
    ) {
        let should_insert = match self.brand_kits.get(&brand_kit.id) {
            Some(existing) => source >= existing.source,
            None => true,
        };
        if should_insert {
            self.brand_kits.insert(
                brand_kit.id.clone(),
                ResolvedBrandKit {
                    brand_kit,
                    plugin_id,
                    source,
                    manifest_path,
                },
            );
        }
    }

    fn rebuild_platform_presets(&mut self) {
        self.platform_presets.clear();
        for tier in [
            PluginSource::BuiltIn,
            PluginSource::Global,
            PluginSource::ProjectLocal,
        ] {
            for loaded in self.plugins.values().filter(|plugin| plugin.source == tier) {
                for preset in &loaded.manifest.platform_presets {
                    self.platform_presets.insert(
                        preset.id.clone(),
                        ResolvedPlatformPreset {
                            preset: preset.clone(),
                            plugin_id: loaded.manifest.id.clone(),
                            source: loaded.source,
                        },
                    );
                }
            }
        }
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

            let project_root = match source {
                PluginSource::ProjectLocal => Some(canonical_parent.as_path()),
                PluginSource::BuiltIn | PluginSource::Global => None,
            };

            if canonical_entry.is_file() {
                let is_json = canonical_entry
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("json"));
                if is_json {
                    self.load_manifest_file(&canonical_entry, project_root, source, limits);
                }
            } else if canonical_entry.is_dir() {
                for manifest_file_name in [
                    PLUGIN_MANIFEST_FILE_NAME,
                    MEDIA_TOOL_MANIFEST_FILE_NAME,
                    BRAND_KIT_MANIFEST_FILE_NAME,
                ] {
                    match verify_existing_child_within_root(&canonical_entry, manifest_file_name) {
                        Ok(Some(manifest_path)) => {
                            if !manifest_path.starts_with(&plugins_root) {
                                self.warnings.push(PluginWarning {
                                    source,
                                    path: canonical_entry
                                        .join(manifest_file_name)
                                        .to_string_lossy()
                                        .into_owned(),
                                    code: PluginWarningCode::PathTraversal,
                                    message: format!(
                                        "{manifest_file_name} escapes plugins root via symlink"
                                    ),
                                });
                                continue;
                            }
                            if manifest_path.is_file() {
                                if manifest_file_name == MEDIA_TOOL_MANIFEST_FILE_NAME {
                                    self.load_media_tool_file(&manifest_path, source, limits);
                                } else if manifest_file_name == BRAND_KIT_MANIFEST_FILE_NAME {
                                    self.load_brand_kit_file(
                                        &manifest_path,
                                        project_root,
                                        source,
                                        limits,
                                    );
                                } else {
                                    self.load_manifest_file(
                                        &manifest_path,
                                        project_root,
                                        source,
                                        limits,
                                    );
                                }
                            } else {
                                self.warnings.push(PluginWarning {
                                    source,
                                    path: manifest_path.to_string_lossy().into_owned(),
                                    code: PluginWarningCode::InvalidManifest,
                                    message: format!("{manifest_file_name} is not a regular file"),
                                });
                            }
                        }
                        Ok(None) => {}
                        Err(DocError::PathTraversal { path }) => {
                            self.warnings.push(PluginWarning {
                                source,
                                path: path.to_string_lossy().into_owned(),
                                code: PluginWarningCode::PathTraversal,
                                message: format!(
                                    "{manifest_file_name} escapes plugin directory via symlink"
                                ),
                            });
                        }
                        Err(err) => {
                            self.warnings.push(PluginWarning {
                                source,
                                path: canonical_entry
                                    .join(manifest_file_name)
                                    .to_string_lossy()
                                    .into_owned(),
                                code: PluginWarningCode::IoError,
                                message: err.to_string(),
                            });
                        }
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
        project_root: Option<&Path>,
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

        if looks_like_media_tool_manifest(&bytes, limits) {
            match MediaToolManifest::from_json_bytes_with_limits(&bytes, limits) {
                Ok(tool) => {
                    let plugin_id = tool.id.clone();
                    self.register_media_tool(tool, plugin_id, source);
                }
                Err(err) => {
                    self.push_manifest_warning(manifest_path, source, err);
                }
            }
            return;
        }

        if looks_like_brand_kit_manifest(&bytes, limits) {
            self.parse_and_register_brand_kit(manifest_path, &bytes, project_root, source, limits);
            return;
        }

        match PluginManifest::from_json_bytes_with_limits(&bytes, limits) {
            Ok(manifest) => {
                self.register_manifest(
                    manifest,
                    source,
                    Some(manifest_path.to_string_lossy().into_owned()),
                );
            }
            Err(err) => {
                self.push_manifest_warning(manifest_path, source, err);
            }
        }
    }

    fn load_brand_kit_file(
        &mut self,
        manifest_path: &Path,
        project_root: Option<&Path>,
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
                        "brand kit manifest exceeds size limit ({actual} bytes > {max} bytes)"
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

        self.parse_and_register_brand_kit(manifest_path, &bytes, project_root, source, limits);
    }

    fn parse_and_register_brand_kit(
        &mut self,
        manifest_path: &Path,
        bytes: &[u8],
        project_root: Option<&Path>,
        source: PluginSource,
        limits: PluginParseLimits,
    ) {
        let kit = match BrandKitManifest::from_json_bytes_with_limits(bytes, limits) {
            Ok(kit) => kit,
            Err(err) => {
                self.push_manifest_warning(manifest_path, source, err);
                return;
            }
        };

        if let Some(ref logo_path) = kit.logo_path {
            if let Some(manifest_dir) = manifest_path.parent()
                && let Err(err) = check_optional_logo_within_root(manifest_dir, logo_path)
            {
                self.push_manifest_warning(manifest_path, source, err);
                return;
            }
            if let Some(proj_root) = project_root
                && let Err(err) = check_optional_logo_within_root(proj_root, logo_path)
            {
                self.push_manifest_warning(manifest_path, source, err);
                return;
            }
        }

        let plugin_id = kit.id.clone();
        self.register_brand_kit(
            kit,
            plugin_id,
            source,
            Some(manifest_path.to_string_lossy().into_owned()),
        );
    }

    fn load_media_tool_file(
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
                        "media tool manifest exceeds size limit ({actual} bytes > {max} bytes)"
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

        match MediaToolManifest::from_json_bytes_with_limits(&bytes, limits) {
            Ok(tool) => {
                let plugin_id = tool.id.clone();
                self.register_media_tool(tool, plugin_id, source);
            }
            Err(err) => {
                self.push_manifest_warning(manifest_path, source, err);
            }
        }
    }

    fn push_manifest_warning(
        &mut self,
        manifest_path: &Path,
        source: PluginSource,
        err: PluginError,
    ) {
        let code = match &err {
            PluginError::ManifestTooLarge { .. } | PluginError::OutputTooLarge { .. } => {
                PluginWarningCode::ManifestTooLarge
            }
            PluginError::NestingTooDeep { .. } => PluginWarningCode::NestingTooDeep,
            PluginError::MalformedJson { .. } | PluginError::InvalidUtf8 { .. } => {
                PluginWarningCode::MalformedManifest
            }
            PluginError::UnsupportedSchemaVersion { .. }
            | PluginError::InvalidField { .. }
            | PluginError::PresetNotFound { .. }
            | PluginError::BrandKitNotFound { .. }
            | PluginError::VariableTypeMismatch { .. }
            | PluginError::ToolNotFound { .. }
            | PluginError::MockBinaryNotFound
            | PluginError::Proto(_) => PluginWarningCode::InvalidManifest,
            PluginError::PathTraversal { .. } => PluginWarningCode::PathTraversal,
            PluginError::Doc(DocError::PathTraversal { .. }) => PluginWarningCode::PathTraversal,
            PluginError::Doc(DocError::NestingTooDeep { .. }) => PluginWarningCode::NestingTooDeep,
            PluginError::Doc(DocError::FileTooLarge { .. }) => PluginWarningCode::ManifestTooLarge,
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

#[derive(Deserialize)]
struct TopLevelMediaToolProbe {
    #[serde(default)]
    binary: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct TopLevelBrandKitProbe {
    #[serde(default)]
    palette: Option<serde_json::Value>,
    #[serde(default)]
    typography: Option<serde_json::Value>,
    #[serde(default)]
    font_sizes: Option<serde_json::Value>,
    #[serde(default)]
    logo_path: Option<serde_json::Value>,
    #[serde(default)]
    voice_notes: Option<serde_json::Value>,
}

fn looks_like_media_tool_manifest(bytes: &[u8], limits: PluginParseLimits) -> bool {
    if bytes.len() > limits.max_bytes {
        return false;
    }
    if validate_json_depth(bytes, limits.max_depth).is_err() {
        return false;
    }
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    serde_json::from_str::<TopLevelMediaToolProbe>(text)
        .map(|probe| probe.binary.is_some())
        .unwrap_or(false)
}

fn looks_like_brand_kit_manifest(bytes: &[u8], limits: PluginParseLimits) -> bool {
    if bytes.len() > limits.max_bytes {
        return false;
    }
    if validate_json_depth(bytes, limits.max_depth).is_err() {
        return false;
    }
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    serde_json::from_str::<TopLevelBrandKitProbe>(text)
        .map(|probe| {
            probe.palette.is_some()
                || probe.typography.is_some()
                || probe.font_sizes.is_some()
                || probe.logo_path.is_some()
                || probe.voice_notes.is_some()
        })
        .unwrap_or(false)
}
