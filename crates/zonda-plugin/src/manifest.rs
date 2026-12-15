use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use zonda_doc::{
    DocError, ExportFormat, MAX_CANVAS_DIMENSION, Project, validate_identifier, validate_json_depth,
    validate_label,
};
use zonda_proto::Command;
use zonda_time::FrameRate;

use crate::error::PluginError;
use crate::skill::DEFAULT_MAX_SKILL_BYTES;

/// Current declarative plugin manifest schema version.
pub const PLUGIN_MANIFEST_SCHEMA_VERSION: u32 = 1;

/// Default maximum byte size allowed when loading untrusted plugin manifests (256 KiB).
pub const DEFAULT_MAX_PLUGIN_MANIFEST_BYTES: usize = 256 * 1024;

/// Default maximum JSON container nesting depth allowed when loading untrusted plugin manifests.
pub const DEFAULT_MAX_PLUGIN_MANIFEST_DEPTH: usize = 32;

/// Default maximum number of entries scanned per plugin directory tier.
pub const DEFAULT_MAX_PLUGIN_FILES: usize = 256;

/// Default maximum number of platform presets allowed inside a single plugin manifest.
pub const DEFAULT_MAX_PRESETS_PER_MANIFEST: usize = 64;

/// Namespaced prefix under `Project.ext` storing applied Platform Preset and safe-zone metadata.
pub const PLATFORM_PRESET_EXT_NAMESPACE: &str = "zonda.platform_preset";

const MAX_PLATFORMS_PER_PRESET: usize = 32;
const RECT_EPSILON: f32 = 1e-5;

/// Pre-decode resource bounds enforced when parsing untrusted plugin manifests, skills, and scanning directories.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PluginParseLimits {
    pub max_bytes: usize,
    pub max_depth: usize,
    pub max_files: usize,
    pub max_skill_bytes: usize,
}

impl Default for PluginParseLimits {
    fn default() -> Self {
        Self {
            max_bytes: DEFAULT_MAX_PLUGIN_MANIFEST_BYTES,
            max_depth: DEFAULT_MAX_PLUGIN_MANIFEST_DEPTH,
            max_files: DEFAULT_MAX_PLUGIN_FILES,
            max_skill_bytes: DEFAULT_MAX_SKILL_BYTES,
        }
    }
}

/// Normalized rectangle in `[0.0, 1.0]` canvas coordinates used for action/title safe-zone overlays.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NormalizedRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl NormalizedRect {
    /// Returns `[x, y, width, height]` suitable for passing into `zonda-render` guide overlays.
    pub fn as_array(&self) -> [f32; 4] {
        [self.x, self.y, self.width, self.height]
    }

    pub fn validate(&self, field: &'static str) -> Result<(), PluginError> {
        let Self {
            x,
            y,
            width,
            height,
        } = *self;
        if !x.is_finite() || !y.is_finite() || !width.is_finite() || !height.is_finite() {
            return Err(PluginError::InvalidField {
                field,
                reason: "normalized rectangle coordinates must be finite",
            });
        }
        if x < 0.0 || y < 0.0 || width <= 0.0 || height <= 0.0 {
            return Err(PluginError::InvalidField {
                field,
                reason: "normalized rectangle must have non-negative origin and strictly positive size",
            });
        }
        if x + width > 1.0 + RECT_EPSILON || y + height > 1.0 + RECT_EPSILON {
            return Err(PluginError::InvalidField {
                field,
                reason: "normalized rectangle must stay within [0.0, 1.0] canvas bounds",
            });
        }
        Ok(())
    }
}

/// Action-safe (90% standard) and title-safe (80% standard) overlay rectangles for a Platform Preset.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SafeZoneGuides {
    pub action_safe: NormalizedRect,
    pub title_safe: NormalizedRect,
}

impl SafeZoneGuides {
    /// Canonical centered 90% action-safe and 80% title-safe overlay rectangles.
    pub const fn standard_90_80() -> Self {
        Self {
            action_safe: NormalizedRect {
                x: 0.05,
                y: 0.05,
                width: 0.90,
                height: 0.90,
            },
            title_safe: NormalizedRect {
                x: 0.10,
                y: 0.10,
                width: 0.80,
                height: 0.80,
            },
        }
    }

    pub fn validate(&self) -> Result<(), PluginError> {
        let Self {
            action_safe,
            title_safe,
        } = self;
        action_safe.validate("safe_zones.action_safe")?;
        title_safe.validate("safe_zones.title_safe")?;
        Ok(())
    }
}

/// Default export format and exact rational frame rate declared by a Platform Preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportDefaults {
    pub format: ExportFormat,
    pub frame_rate: FrameRate,
}

impl ExportDefaults {
    pub fn validate(&self) -> Result<(), PluginError> {
        let Self { format, frame_rate } = self;
        match format {
            ExportFormat::Png
            | ExportFormat::Jpg
            | ExportFormat::Webp
            | ExportFormat::Pdf
            | ExportFormat::Mp4 => {}
        }
        frame_rate
            .validate()
            .map_err(|_| PluginError::InvalidField {
                field: "export_defaults.frame_rate",
                reason: "frame_rate numerator and denominator must be strictly positive",
            })?;
        Ok(())
    }
}

/// Declarative Platform Preset pack entry (strictly outside `zonda-doc` Core).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlatformPreset {
    pub id: String,
    pub name: String,
    pub aspect_ratio: String,
    pub width: u32,
    pub height: u32,
    pub platforms: Vec<String>,
    pub export_defaults: ExportDefaults,
    pub safe_zones: SafeZoneGuides,
}

impl PlatformPreset {
    pub fn validate(&self) -> Result<(), PluginError> {
        let Self {
            id,
            name,
            aspect_ratio,
            width,
            height,
            platforms,
            export_defaults,
            safe_zones,
        } = self;

        validate_plugin_identifier(id, "platform_preset.id")?;
        validate_label(name, "platform_preset.name")?;
        validate_label(aspect_ratio, "platform_preset.aspect_ratio")?;
        if *width == 0 || *height == 0 {
            return Err(PluginError::InvalidField {
                field: "platform_preset.dimensions",
                reason: "width and height must be greater than zero",
            });
        }
        if *width > MAX_CANVAS_DIMENSION || *height > MAX_CANVAS_DIMENSION {
            return Err(PluginError::InvalidField {
                field: "platform_preset.dimensions",
                reason: "dimensions exceed maximum supported canvas size",
            });
        }
        if platforms.is_empty() || platforms.len() > MAX_PLATFORMS_PER_PRESET {
            return Err(PluginError::InvalidField {
                field: "platform_preset.platforms",
                reason: "preset must list between 1 and 32 target platforms",
            });
        }
        for platform in platforms {
            validate_label(platform, "platform_preset.platforms")?;
        }
        export_defaults.validate()?;
        safe_zones.validate()?;
        Ok(())
    }

    /// Emits typed `zonda-proto` Commands applying this Platform Preset to `composition_id`
    /// without mutating `zonda-doc` directly (ADR-0001).
    pub fn apply_commands(
        &self,
        plugin_id: &str,
        composition_id: &str,
    ) -> Result<Vec<Command>, PluginError> {
        self.validate()?;
        validate_plugin_identifier(plugin_id, "plugin.id")?;
        let namespace = composition_preset_ext_key(composition_id)?;

        let metadata = AppliedPlatformPresetMetadata {
            preset_id: self.id.clone(),
            plugin_id: plugin_id.to_string(),
            name: self.name.clone(),
            aspect_ratio: self.aspect_ratio.clone(),
            width: self.width,
            height: self.height,
            platforms: self.platforms.clone(),
            export_defaults: self.export_defaults,
            safe_zones: self.safe_zones,
        };
        let ext_value =
            serde_json::to_value(&metadata).map_err(|source| PluginError::MalformedJson { source })?;

        let resize_cmd = Command::ResizeComposition {
            composition_id: composition_id.to_string(),
            width: self.width,
            height: self.height,
        };
        let ext_cmd = Command::SetProjectExt {
            namespace,
            value: Some(ext_value),
        };
        resize_cmd.validate()?;
        ext_cmd.validate()?;

        Ok(vec![resize_cmd, ext_cmd])
    }
}

/// Declarative plugin manifest loaded by `zonda-plugin` from built-in, global, or project-local packs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginManifest {
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub platform_presets: Vec<PlatformPreset>,
}

impl PluginManifest {
    pub fn validate(&self) -> Result<(), PluginError> {
        let Self {
            schema_version,
            id,
            name,
            version,
            description,
            platform_presets,
        } = self;

        if *schema_version != PLUGIN_MANIFEST_SCHEMA_VERSION {
            return Err(PluginError::UnsupportedSchemaVersion {
                found: *schema_version,
                expected: PLUGIN_MANIFEST_SCHEMA_VERSION,
            });
        }
        validate_plugin_identifier(id, "manifest.id")?;
        validate_label(name, "manifest.name")?;
        validate_label(version, "manifest.version")?;
        if let Some(desc) = description
            && desc.contains('\0')
        {
            return Err(PluginError::InvalidField {
                field: "manifest.description",
                reason: "description cannot contain NUL bytes",
            });
        }
        if platform_presets.len() > DEFAULT_MAX_PRESETS_PER_MANIFEST {
            return Err(PluginError::InvalidField {
                field: "manifest.platform_presets",
                reason: "manifest exceeds maximum allowed platform presets",
            });
        }
        let mut seen_ids = BTreeSet::new();
        for preset in platform_presets {
            preset.validate()?;
            if !seen_ids.insert(preset.id.as_str()) {
                return Err(PluginError::InvalidField {
                    field: "manifest.platform_presets",
                    reason: "duplicate platform preset id within manifest",
                });
            }
        }
        Ok(())
    }

    /// Parses and validates an untrusted manifest byte slice using [`PluginParseLimits::default`].
    pub fn from_json_bytes(bytes: &[u8]) -> Result<Self, PluginError> {
        Self::from_json_bytes_with_limits(bytes, PluginParseLimits::default())
    }

    /// Parses and validates an untrusted manifest byte slice with explicit pre-decode size and depth bounds.
    pub fn from_json_bytes_with_limits(
        bytes: &[u8],
        limits: PluginParseLimits,
    ) -> Result<Self, PluginError> {
        if bytes.len() > limits.max_bytes {
            return Err(PluginError::ManifestTooLarge {
                actual: bytes.len() as u64,
                max: limits.max_bytes,
            });
        }

        if let Err(err) = validate_json_depth(bytes, limits.max_depth) {
            return match err {
                DocError::NestingTooDeep { max_depth } => {
                    Err(PluginError::NestingTooDeep { max_depth })
                }
                other => Err(PluginError::Doc(other)),
            };
        }

        let text =
            std::str::from_utf8(bytes).map_err(|source| PluginError::InvalidUtf8 { source })?;
        let manifest: Self =
            serde_json::from_str(text).map_err(|source| PluginError::MalformedJson { source })?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// Parses and validates an untrusted UTF-8 manifest JSON string using [`PluginParseLimits::default`].
    pub fn from_json_str(input: &str) -> Result<Self, PluginError> {
        Self::from_json_bytes(input.as_bytes())
    }
}

/// Typed namespaced metadata persisted in `Project.ext["zonda.platform_preset.<composition_id>"]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppliedPlatformPresetMetadata {
    pub preset_id: String,
    pub plugin_id: String,
    pub name: String,
    pub aspect_ratio: String,
    pub width: u32,
    pub height: u32,
    pub platforms: Vec<String>,
    pub export_defaults: ExportDefaults,
    pub safe_zones: SafeZoneGuides,
}

impl AppliedPlatformPresetMetadata {
    pub fn validate(&self) -> Result<(), PluginError> {
        let Self {
            preset_id,
            plugin_id,
            name,
            aspect_ratio,
            width,
            height,
            platforms,
            export_defaults,
            safe_zones,
        } = self;

        validate_plugin_identifier(preset_id, "applied_preset.preset_id")?;
        validate_plugin_identifier(plugin_id, "applied_preset.plugin_id")?;
        validate_label(name, "applied_preset.name")?;
        validate_label(aspect_ratio, "applied_preset.aspect_ratio")?;
        if *width == 0
            || *height == 0
            || *width > MAX_CANVAS_DIMENSION
            || *height > MAX_CANVAS_DIMENSION
        {
            return Err(PluginError::InvalidField {
                field: "applied_preset.dimensions",
                reason: "dimensions must be in 1..=MAX_CANVAS_DIMENSION",
            });
        }
        if platforms.is_empty() || platforms.len() > MAX_PLATFORMS_PER_PRESET {
            return Err(PluginError::InvalidField {
                field: "applied_preset.platforms",
                reason: "platforms must be non-empty",
            });
        }
        for p in platforms {
            validate_label(p, "applied_preset.platforms")?;
        }
        export_defaults.validate()?;
        safe_zones.validate()?;
        Ok(())
    }
}

/// Builds the canonical namespaced `Project.ext` key for a composition's active Platform Preset.
pub fn composition_preset_ext_key(composition_id: &str) -> Result<String, PluginError> {
    validate_identifier(composition_id, "composition_id")?;
    if composition_id.chars().any(char::is_whitespace)
        || composition_id.contains("..")
        || composition_id.starts_with('.')
        || composition_id.ends_with('.')
    {
        return Err(PluginError::InvalidField {
            field: "composition_id",
            reason: "composition_id cannot contain whitespace or relative dot segments",
        });
    }
    Ok(format!("{PLATFORM_PRESET_EXT_NAMESPACE}.{composition_id}"))
}

/// Reads and validates the active Platform Preset metadata for `composition_id` from `project.ext`.
pub fn read_applied_platform_preset(
    project: &Project,
    composition_id: &str,
) -> Result<Option<AppliedPlatformPresetMetadata>, PluginError> {
    let key = composition_preset_ext_key(composition_id)?;
    let Some(value) = project.ext.get(&key) else {
        return Ok(None);
    };
    let parsed: AppliedPlatformPresetMetadata =
        serde_json::from_value(value.clone()).map_err(|source| PluginError::MalformedJson { source })?;
    parsed.validate()?;
    Ok(Some(parsed))
}

pub(crate) fn validate_plugin_identifier(id: &str, field: &'static str) -> Result<(), PluginError> {
    validate_identifier(id, field)?;
    if id.contains("..") {
        return Err(PluginError::InvalidField {
            field,
            reason: "identifier cannot contain parent-directory traversal segments",
        });
    }
    if id.chars().any(char::is_whitespace) {
        return Err(PluginError::InvalidField {
            field,
            reason: "identifier cannot contain whitespace",
        });
    }
    Ok(())
}
