use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use zonda_doc::{
    ColorRgba, DocError, MAX_FONT_FAMILY_BYTES, MAX_FONT_SIZE, MAX_VARIABLE_STRING_BYTES,
    MIN_FONT_SIZE, Project, Variable, VariableId, VariableValue, sha256_bytes, validate_identifier,
    validate_json_depth, validate_label, validate_no_traversal,
};
use zonda_proto::{Command, Transaction};

use crate::error::PluginError;
use crate::manifest::{
    PLUGIN_MANIFEST_SCHEMA_VERSION, PluginParseLimits, validate_plugin_identifier,
};

/// Standard manifest filename inside a Brand Kit pack subdirectory (`<plugins>/<pack>/brand-kit.json`).
pub const BRAND_KIT_MANIFEST_FILE_NAME: &str = "brand-kit.json";

/// Namespaced key under `Project.ext` and `Variable.ext` storing applied Brand Kit metadata.
pub const BRAND_KIT_EXT_NAMESPACE: &str = "zonda.brand_kit";

/// Canonical Core `VariableId` bound to a Brand Kit's logo asset reference.
pub const BRAND_KIT_LOGO_VARIABLE_ID: &str = "asset.logo";

/// Canonical Core `VariableId` bound to a Brand Kit's voice notes.
pub const BRAND_KIT_VOICE_NOTES_VARIABLE_ID: &str = "voice.notes";

/// Maximum number of palette color entries allowed inside a single Brand Kit manifest.
pub const MAX_BRAND_KIT_COLORS: usize = 64;

/// Maximum number of typography font-family entries allowed inside a single Brand Kit manifest.
pub const MAX_BRAND_KIT_FONTS: usize = 32;

/// Maximum number of font-size scalar entries allowed inside a single Brand Kit manifest.
pub const MAX_BRAND_KIT_FONT_SIZES: usize = 32;

/// Maximum UTF-8 byte length allowed for a Brand Kit token segment (e.g. `"primary"`, `"heading"`).
pub const MAX_BRAND_TOKEN_KEY_BYTES: usize = 64;

/// Maximum UTF-8 byte length allowed for a Brand Kit `logo_path`.
pub const MAX_BRAND_LOGO_PATH_BYTES: usize = 512;

/// Maximum UTF-8 byte length allowed for Brand Kit `voice_notes` (16 KiB).
pub const MAX_BRAND_VOICE_NOTES_BYTES: usize = 16 * 1024;

const MAX_PACK_DIR_SLUG_BYTES: usize = 48;
const PACK_DIR_HASH_HEX_LEN: usize = 8;

/// Derives a deterministic, collision-free, filesystem-safe `<pack-dir>` name under
/// `<project>/plugins/` from a validated Brand Kit identifier (`brand-kit-<slug>-<hash>`).
pub fn brand_kit_pack_dir_name(id: &str) -> Result<String, PluginError> {
    validate_plugin_identifier(id, "brand_kit.id")?;

    let mut slug = String::new();
    let mut last_was_dash = false;
    for ch in id.chars() {
        if slug.len() >= MAX_PACK_DIR_SLUG_BYTES {
            break;
        }
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            last_was_dash = false;
        } else if ch == '_' {
            slug.push('_');
            last_was_dash = false;
        } else if !last_was_dash && !slug.is_empty() {
            slug.push('-');
            last_was_dash = true;
        }
    }
    let trimmed = slug.trim_matches('-');
    let safe_slug = if trimmed.is_empty() { "kit" } else { trimmed };

    let digest = sha256_bytes(id.as_bytes());
    let short_hash = digest
        .get(..PACK_DIR_HASH_HEX_LEN)
        .unwrap_or(digest.as_str());
    Ok(format!("brand-kit-{safe_slug}-{short_hash}"))
}

/// Declarative Brand Kit plugin pack manifest (strictly outside `zonda-doc` Core, ADR-0001).
///
/// Bundles named palette colors, typography font tokens, optional font-size tokens, a validated
/// relative logo asset path, and brand voice guidelines. Applying a Brand Kit emits typed
/// `zonda-proto::Command`s binding concrete values onto generic Core `Variable`s and namespaced
/// `ext` metadata without mutating `zonda-doc` directly.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrandKitManifest {
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Named palette colors (accepts `{ r, g, b, a }` or `#RRGGBB` / `#RRGGBBAA` in JSON),
    /// bound onto Core Variables `"color.<key>"`.
    #[serde(deserialize_with = "deserialize_palette")]
    pub palette: BTreeMap<String, ColorRgba>,
    /// Named typography font-family tokens (e.g. `"heading"`, `"body"`, `"mono"`),
    /// bound onto Core Variables `"font.<key>"`.
    #[serde(default)]
    pub typography: BTreeMap<String, String>,
    /// Optional named font-size scalar tokens in canvas pixels (`[1.0, 1024.0]`),
    /// bound onto Core Variables `"font_size.<key>"`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub font_sizes: BTreeMap<String, f32>,
    /// Optional relative logo asset reference validated strictly against path traversal and symlinks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo_path: Option<String>,
    /// Optional brand tone and voice notes (bounded UTF-8 text, no NUL bytes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice_notes: Option<String>,
}

/// Typed namespaced metadata persisted in `Project.ext["zonda.brand_kit"]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppliedBrandKitMetadata {
    pub brand_kit_id: String,
    pub plugin_id: String,
    pub name: String,
    pub version: String,
    #[serde(deserialize_with = "deserialize_palette")]
    pub palette: BTreeMap<String, ColorRgba>,
    #[serde(default)]
    pub typography: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub font_sizes: BTreeMap<String, f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice_notes: Option<String>,
    pub bound_variables: Vec<String>,
}

impl BrandKitManifest {
    /// Validates all Brand Kit fields, token bounds, color ranges, font names, logo path safety,
    /// and voice-note limits exhaustively.
    pub fn validate(&self) -> Result<(), PluginError> {
        let Self {
            schema_version,
            id,
            name,
            version,
            description,
            palette,
            typography,
            font_sizes,
            logo_path,
            voice_notes,
        } = self;

        if *schema_version != PLUGIN_MANIFEST_SCHEMA_VERSION {
            return Err(PluginError::UnsupportedSchemaVersion {
                found: *schema_version,
                expected: PLUGIN_MANIFEST_SCHEMA_VERSION,
            });
        }
        validate_plugin_identifier(id, "brand_kit.id")?;
        validate_label(name, "brand_kit.name")?;
        validate_label(version, "brand_kit.version")?;
        if let Some(desc) = description
            && desc.contains('\0')
        {
            return Err(PluginError::InvalidField {
                field: "brand_kit.description",
                reason: "description cannot contain NUL bytes",
            });
        }

        validate_palette(palette)?;
        validate_typography(typography)?;
        validate_font_sizes(font_sizes)?;

        if let Some(logo) = logo_path {
            validate_brand_logo_path(logo)?;
        }
        if let Some(notes) = voice_notes {
            validate_voice_notes(notes)?;
        }

        Ok(())
    }

    /// Parses and validates an untrusted Brand Kit manifest byte slice using [`PluginParseLimits::default`].
    pub fn from_json_bytes(bytes: &[u8]) -> Result<Self, PluginError> {
        Self::from_json_bytes_with_limits(bytes, PluginParseLimits::default())
    }

    /// Parses and validates an untrusted Brand Kit manifest byte slice with explicit pre-decode
    /// byte-size and JSON nesting-depth bounds.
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

    /// Parses and validates an untrusted UTF-8 Brand Kit JSON string using [`PluginParseLimits::default`].
    pub fn from_json_str(input: &str) -> Result<Self, PluginError> {
        Self::from_json_bytes(input.as_bytes())
    }

    /// Emits typed `zonda-proto::Command`s binding this Brand Kit's tokens onto Core `Variable`s
    /// and namespaced `Project.ext["zonda.brand_kit"]` without mutating `project` (ADR-0001).
    ///
    /// Inspects `project.variables` read-only to choose [`Command::DefineVariable`] for new tokens
    /// and [`Command::SetVariable`] for existing tokens (preserving unrelated `Variable.ext` keys).
    ///
    /// **Detachment policy on kit switch**:
    /// - Any token previously bound by an active Brand Kit (`Project.ext["zonda.brand_kit"]` or
    ///   carrying `Variable.ext["zonda.brand_kit"]`) that is NOT defined by the new Brand Kit has
    ///   its `zonda.brand_kit` metadata entry stripped in the same atomic Transaction via
    ///   [`Command::SetVariable`]:
    ///   - `palette`, `typography`, and `font_sizes` tokens retain their last concrete value so
    ///     existing layer bindings remain valid and non-destructive, while explicitly detaching
    ///     them from the previous Brand Kit.
    ///   - `asset.logo` and `voice.notes` are cleared to `""` and detached when omitted by the
    ///     new Brand Kit.
    /// - Because all upserts, detachments, and `SetProjectExt` execute in one atomic Transaction,
    ///   a single `Undo` reverts every token value and `zonda.brand_kit` tag back to the prior kit.
    pub fn apply_commands(
        &self,
        plugin_id: &str,
        project: &Project,
    ) -> Result<Vec<Command>, PluginError> {
        self.validate()?;
        validate_plugin_identifier(plugin_id, "plugin.id")?;

        let mut commands = Vec::new();
        let mut bound_variables = Vec::new();
        let mut touched_ids = BTreeSet::new();

        for (key, color) in &self.palette {
            let var_id = brand_kit_color_variable_id(key)?;
            let display_name = format!("{} Color ({key})", self.name);
            let cmd = build_upsert_variable_command(
                project,
                var_id.clone(),
                display_name,
                VariableValue::Color(*color),
                &self.id,
                plugin_id,
                &format!("palette.{key}"),
            )?;
            bound_variables.push(var_id.as_str().to_string());
            touched_ids.insert(var_id);
            commands.push(cmd);
        }

        for (key, family) in &self.typography {
            let var_id = brand_kit_font_variable_id(key)?;
            let display_name = format!("{} Font ({key})", self.name);
            let cmd = build_upsert_variable_command(
                project,
                var_id.clone(),
                display_name,
                VariableValue::Font(family.clone()),
                &self.id,
                plugin_id,
                &format!("typography.{key}"),
            )?;
            bound_variables.push(var_id.as_str().to_string());
            touched_ids.insert(var_id);
            commands.push(cmd);
        }

        for (key, size) in &self.font_sizes {
            let var_id = brand_kit_font_size_variable_id(key)?;
            let display_name = format!("{} Font Size ({key})", self.name);
            let cmd = build_upsert_variable_command(
                project,
                var_id.clone(),
                display_name,
                VariableValue::Scalar(*size),
                &self.id,
                plugin_id,
                &format!("font_size.{key}"),
            )?;
            bound_variables.push(var_id.as_str().to_string());
            touched_ids.insert(var_id);
            commands.push(cmd);
        }

        let logo_var_id = VariableId::new(BRAND_KIT_LOGO_VARIABLE_ID)?;
        match &self.logo_path {
            Some(logo) => {
                let cmd = build_upsert_variable_command(
                    project,
                    logo_var_id.clone(),
                    format!("{} Logo", self.name),
                    VariableValue::String(logo.clone()),
                    &self.id,
                    plugin_id,
                    "logo",
                )?;
                bound_variables.push(logo_var_id.as_str().to_string());
                touched_ids.insert(logo_var_id);
                commands.push(cmd);
            }
            None if project.variables.contains_key(&logo_var_id) => {
                let cmd = build_clear_and_detach_string_command(project, logo_var_id.clone())?;
                touched_ids.insert(logo_var_id);
                commands.push(cmd);
            }
            None => {}
        }

        let voice_var_id = VariableId::new(BRAND_KIT_VOICE_NOTES_VARIABLE_ID)?;
        match &self.voice_notes {
            Some(notes) => {
                let cmd = build_upsert_variable_command(
                    project,
                    voice_var_id.clone(),
                    format!("{} Voice Notes", self.name),
                    VariableValue::String(notes.clone()),
                    &self.id,
                    plugin_id,
                    "voice_notes",
                )?;
                bound_variables.push(voice_var_id.as_str().to_string());
                touched_ids.insert(voice_var_id);
                commands.push(cmd);
            }
            None if project.variables.contains_key(&voice_var_id) => {
                let cmd = build_clear_and_detach_string_command(project, voice_var_id.clone())?;
                touched_ids.insert(voice_var_id);
                commands.push(cmd);
            }
            None => {}
        }

        // Detach any remaining tokens from a previously applied Brand Kit that this kit omits
        // so stale `Variable.ext["zonda.brand_kit"]` ownership tags never linger after switching.
        let mut stale_ids = BTreeSet::new();
        if let Ok(Some(prior)) = read_applied_brand_kit(project) {
            for raw_id in prior.bound_variables {
                if let Ok(var_id) = VariableId::new(raw_id)
                    && !touched_ids.contains(&var_id)
                {
                    stale_ids.insert(var_id);
                }
            }
        }
        for (var_id, variable) in &project.variables {
            if variable.ext.contains_key(BRAND_KIT_EXT_NAMESPACE) && !touched_ids.contains(var_id) {
                stale_ids.insert(var_id.clone());
            }
        }
        for stale_id in stale_ids {
            if let Some(existing) = project.variables.get(&stale_id)
                && existing.ext.contains_key(BRAND_KIT_EXT_NAMESPACE)
            {
                let mut cleaned_ext = existing.ext.clone();
                let _ = cleaned_ext.remove(BRAND_KIT_EXT_NAMESPACE);
                let cmd = Command::SetVariable {
                    variable_id: stale_id,
                    value: existing.value.clone(),
                    ext: Some(cleaned_ext),
                };
                cmd.validate()?;
                commands.push(cmd);
            }
        }

        let metadata = AppliedBrandKitMetadata {
            brand_kit_id: self.id.clone(),
            plugin_id: plugin_id.to_string(),
            name: self.name.clone(),
            version: self.version.clone(),
            palette: self.palette.clone(),
            typography: self.typography.clone(),
            font_sizes: self.font_sizes.clone(),
            logo_path: self.logo_path.clone(),
            voice_notes: self.voice_notes.clone(),
            bound_variables,
        };
        metadata.validate()?;
        let ext_value = serde_json::to_value(&metadata)
            .map_err(|source| PluginError::MalformedJson { source })?;
        let ext_cmd = Command::SetProjectExt {
            namespace: BRAND_KIT_EXT_NAMESPACE.to_string(),
            value: Some(ext_value),
        };
        ext_cmd.validate()?;
        commands.push(ext_cmd);

        Ok(commands)
    }

    /// Builds a validated atomic `zonda-proto::Transaction` applying this Brand Kit onto `project`.
    pub fn build_apply_transaction(
        &self,
        plugin_id: &str,
        project: &Project,
    ) -> Result<Transaction, PluginError> {
        let commands = self.apply_commands(plugin_id, project)?;
        let label = format!("Apply Brand Kit {}", self.id);
        let tx = Transaction::new(label, commands)?;
        Ok(tx)
    }
}

impl AppliedBrandKitMetadata {
    /// Validates all persisted Brand Kit metadata fields exhaustively.
    pub fn validate(&self) -> Result<(), PluginError> {
        let Self {
            brand_kit_id,
            plugin_id,
            name,
            version,
            palette,
            typography,
            font_sizes,
            logo_path,
            voice_notes,
            bound_variables,
        } = self;

        validate_plugin_identifier(brand_kit_id, "applied_brand_kit.brand_kit_id")?;
        validate_plugin_identifier(plugin_id, "applied_brand_kit.plugin_id")?;
        validate_label(name, "applied_brand_kit.name")?;
        validate_label(version, "applied_brand_kit.version")?;
        validate_palette(palette)?;
        validate_typography(typography)?;
        validate_font_sizes(font_sizes)?;
        if let Some(logo) = logo_path {
            validate_brand_logo_path(logo)?;
        }
        if let Some(notes) = voice_notes {
            validate_voice_notes(notes)?;
        }
        let max_bound = MAX_BRAND_KIT_COLORS
            .saturating_add(MAX_BRAND_KIT_FONTS)
            .saturating_add(MAX_BRAND_KIT_FONT_SIZES)
            .saturating_add(2);
        if bound_variables.len() > max_bound {
            return Err(PluginError::InvalidField {
                field: "applied_brand_kit.bound_variables",
                reason: "bound_variables exceeds maximum Brand Kit token count",
            });
        }
        for var_id in bound_variables {
            let _ = VariableId::new(var_id.clone())?;
        }
        Ok(())
    }
}

/// Reads and validates the active Brand Kit metadata from `project.ext["zonda.brand_kit"]`.
pub fn read_applied_brand_kit(
    project: &Project,
) -> Result<Option<AppliedBrandKitMetadata>, PluginError> {
    let Some(value) = project.ext.get(BRAND_KIT_EXT_NAMESPACE) else {
        return Ok(None);
    };
    let parsed: AppliedBrandKitMetadata = serde_json::from_value(value.clone())
        .map_err(|source| PluginError::MalformedJson { source })?;
    parsed.validate()?;
    Ok(Some(parsed))
}

/// Returns the canonical Core [`VariableId`] for a Brand Kit palette color key (`color.<key>`).
pub fn brand_kit_color_variable_id(key: &str) -> Result<VariableId, PluginError> {
    validate_brand_token_key(key, "brand_kit.palette")?;
    Ok(VariableId::new(format!("color.{key}"))?)
}

/// Returns the canonical Core [`VariableId`] for a Brand Kit typography font key (`font.<key>`).
pub fn brand_kit_font_variable_id(key: &str) -> Result<VariableId, PluginError> {
    validate_brand_token_key(key, "brand_kit.typography")?;
    Ok(VariableId::new(format!("font.{key}"))?)
}

/// Returns the canonical Core [`VariableId`] for a Brand Kit font-size key (`font_size.<key>`).
pub fn brand_kit_font_size_variable_id(key: &str) -> Result<VariableId, PluginError> {
    validate_brand_token_key(key, "brand_kit.font_sizes")?;
    Ok(VariableId::new(format!("font_size.{key}"))?)
}

/// Validates a relative Brand Kit `logo_path` against path traversal, absolute paths, backslashes,
/// NUL/control bytes, and excessive length.
pub fn validate_brand_logo_path(raw: &str) -> Result<(), PluginError> {
    if raw.trim().is_empty() {
        return Err(PluginError::InvalidField {
            field: "brand_kit.logo_path",
            reason: "logo_path cannot be empty or whitespace",
        });
    }
    if raw.len() > MAX_BRAND_LOGO_PATH_BYTES {
        return Err(PluginError::InvalidField {
            field: "brand_kit.logo_path",
            reason: "logo_path exceeds maximum byte length",
        });
    }
    if raw.contains('\0') || raw.chars().any(char::is_control) {
        return Err(PluginError::InvalidField {
            field: "brand_kit.logo_path",
            reason: "logo_path cannot contain NUL or control characters",
        });
    }

    let path = Path::new(raw);
    let has_drive_prefix = raw.as_bytes().get(1) == Some(&b':');
    if raw.contains('\\')
        || raw.starts_with('/')
        || raw.starts_with('~')
        || has_drive_prefix
        || path.is_absolute()
    {
        return Err(PluginError::PathTraversal {
            path: PathBuf::from(raw),
        });
    }

    if validate_no_traversal(path).is_err() {
        return Err(PluginError::PathTraversal {
            path: PathBuf::from(raw),
        });
    }

    let mut segment_count = 0usize;
    for segment in raw.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(PluginError::PathTraversal {
                path: PathBuf::from(raw),
            });
        }
        segment_count = segment_count.saturating_add(1);
    }
    if segment_count == 0 {
        return Err(PluginError::PathTraversal {
            path: PathBuf::from(raw),
        });
    }

    for component in path.components() {
        match component {
            Component::Normal(_) => {}
            Component::CurDir | Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(PluginError::PathTraversal {
                    path: PathBuf::from(raw),
                });
            }
        }
    }

    Ok(())
}

/// Checks that if `logo_path` exists under `canonical_root`, neither the target nor any
/// intermediate directory component is a symlink escaping `canonical_root` (or a dangling symlink).
pub(crate) fn check_optional_logo_within_root(
    canonical_root: &Path,
    logo_path: &str,
) -> Result<(), PluginError> {
    validate_brand_logo_path(logo_path)?;

    let mut cursor = canonical_root.to_path_buf();
    for segment in logo_path.split('/') {
        cursor.push(segment);
        match fs::symlink_metadata(&cursor) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    let resolved = fs::canonicalize(&cursor).map_err(|_| {
                        PluginError::PathTraversal {
                            path: cursor.clone(),
                        }
                    })?;
                    if !resolved.starts_with(canonical_root) {
                        return Err(PluginError::PathTraversal { path: cursor });
                    }
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
            Err(source) => {
                return Err(PluginError::Io {
                    path: cursor,
                    source,
                });
            }
        }
    }

    let resolved = fs::canonicalize(&cursor).map_err(|_| PluginError::PathTraversal {
        path: cursor.clone(),
    })?;
    if !resolved.starts_with(canonical_root) {
        return Err(PluginError::PathTraversal { path: cursor });
    }
    if !resolved.is_file() {
        return Err(PluginError::InvalidField {
            field: "brand_kit.logo_path",
            reason: "resolved logo_path must be a regular file",
        });
    }
    Ok(())
}

/// Strictly validates an optional project-relative `logo_path` against `root`:
/// rejects path traversal, absolute paths, any symlink component along the path (escaping,
/// dangling, or intra-project), and non-regular files when the target already exists.
pub fn validate_optional_brand_logo_within_root(
    root: &Path,
    logo_path: &str,
) -> Result<(), PluginError> {
    validate_no_traversal(root).map_err(|_| PluginError::PathTraversal {
        path: root.to_path_buf(),
    })?;
    validate_brand_logo_path(logo_path)?;

    let canonical_root = fs::canonicalize(root).map_err(|source| PluginError::Io {
        path: root.to_path_buf(),
        source,
    })?;

    let mut cursor = canonical_root.clone();
    for segment in logo_path.split('/') {
        cursor.push(segment);
        match fs::symlink_metadata(&cursor) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(PluginError::PathTraversal { path: cursor });
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
            Err(source) => {
                return Err(PluginError::Io {
                    path: cursor,
                    source,
                });
            }
        }
    }

    let resolved = fs::canonicalize(&cursor).map_err(|_| PluginError::PathTraversal {
        path: cursor.clone(),
    })?;
    if !resolved.starts_with(&canonical_root) {
        return Err(PluginError::PathTraversal { path: cursor });
    }
    if !resolved.is_file() {
        return Err(PluginError::InvalidField {
            field: "brand_kit.logo_path",
            reason: "resolved logo_path must be a regular file",
        });
    }
    Ok(())
}

/// Resolves an existing Brand Kit logo file strictly inside `root`, rejecting path traversal,
/// dangling symlinks, symlink escapes, and non-regular files.
pub fn resolve_brand_kit_logo_path(root: &Path, logo_path: &str) -> Result<PathBuf, PluginError> {
    validate_no_traversal(root).map_err(|_| PluginError::PathTraversal {
        path: root.to_path_buf(),
    })?;
    validate_brand_logo_path(logo_path)?;

    let canonical_root = fs::canonicalize(root).map_err(|source| PluginError::Io {
        path: root.to_path_buf(),
        source,
    })?;
    check_optional_logo_within_root(&canonical_root, logo_path)?;

    let candidate = canonical_root.join(logo_path);
    let canonical = fs::canonicalize(&candidate).map_err(|source| PluginError::Io {
        path: candidate,
        source,
    })?;
    if !canonical.starts_with(&canonical_root) {
        return Err(PluginError::PathTraversal { path: canonical });
    }
    if !canonical.is_file() {
        return Err(PluginError::InvalidField {
            field: "brand_kit.logo_path",
            reason: "resolved logo_path must be a regular file",
        });
    }
    Ok(canonical)
}

/// Parses a strict `#RRGGBB` or `#RRGGBBAA` hex sRGB color string into [`ColorRgba`].
pub fn parse_hex_color(input: &str) -> Result<ColorRgba, PluginError> {
    let hex = input.strip_prefix('#').ok_or(PluginError::InvalidField {
        field: "brand_kit.palette",
        reason: "hex color must start with `#` (`#RRGGBB` or `#RRGGBBAA`)",
    })?;
    let bytes = hex.as_bytes();
    if bytes.len() != 6 && bytes.len() != 8 {
        return Err(PluginError::InvalidField {
            field: "brand_kit.palette",
            reason: "hex color must be `#RRGGBB` or `#RRGGBBAA`",
        });
    }
    let r = parse_hex_byte(bytes.get(0..2))?;
    let g = parse_hex_byte(bytes.get(2..4))?;
    let b = parse_hex_byte(bytes.get(4..6))?;
    let a = if bytes.len() == 8 {
        parse_hex_byte(bytes.get(6..8))?
    } else {
        255
    };
    Ok(ColorRgba::from_u8(r, g, b, a))
}

fn parse_hex_byte(pair: Option<&[u8]>) -> Result<u8, PluginError> {
    let slice = pair.ok_or(PluginError::InvalidField {
        field: "brand_kit.palette",
        reason: "invalid hex color length",
    })?;
    if slice.len() != 2 || !slice.iter().all(u8::is_ascii_hexdigit) {
        return Err(PluginError::InvalidField {
            field: "brand_kit.palette",
            reason: "hex color contains non-hexadecimal characters",
        });
    }
    let text = std::str::from_utf8(slice).map_err(|_| PluginError::InvalidField {
        field: "brand_kit.palette",
        reason: "hex color must be ASCII",
    })?;
    u8::from_str_radix(text, 16).map_err(|_| PluginError::InvalidField {
        field: "brand_kit.palette",
        reason: "hex color contains non-hexadecimal characters",
    })
}

fn validate_brand_token_key(key: &str, field: &'static str) -> Result<(), PluginError> {
    validate_identifier(key, field)?;
    if key.len() > MAX_BRAND_TOKEN_KEY_BYTES {
        return Err(PluginError::InvalidField {
            field,
            reason: "brand kit token key exceeds maximum length",
        });
    }
    if key.contains('.') || key.chars().any(char::is_whitespace) {
        return Err(PluginError::InvalidField {
            field,
            reason: "brand kit token key cannot contain dots or whitespace",
        });
    }
    Ok(())
}

fn validate_palette(palette: &BTreeMap<String, ColorRgba>) -> Result<(), PluginError> {
    if palette.is_empty() || palette.len() > MAX_BRAND_KIT_COLORS {
        return Err(PluginError::InvalidField {
            field: "brand_kit.palette",
            reason: "palette must define between 1 and 64 color tokens",
        });
    }
    for (key, color) in palette {
        validate_brand_token_key(key, "brand_kit.palette")?;
        color.validate()?;
    }
    Ok(())
}

fn validate_typography(typography: &BTreeMap<String, String>) -> Result<(), PluginError> {
    if typography.len() > MAX_BRAND_KIT_FONTS {
        return Err(PluginError::InvalidField {
            field: "brand_kit.typography",
            reason: "typography exceeds maximum allowed font tokens (32)",
        });
    }
    for (key, family) in typography {
        validate_brand_token_key(key, "brand_kit.typography")?;
        if family.trim().is_empty() {
            return Err(PluginError::InvalidField {
                field: "brand_kit.typography",
                reason: "font family cannot be empty or whitespace",
            });
        }
        if family.len() > MAX_FONT_FAMILY_BYTES {
            return Err(PluginError::InvalidField {
                field: "brand_kit.typography",
                reason: "font family exceeds maximum length",
            });
        }
        if family.contains('\0') || family.chars().any(char::is_control) {
            return Err(PluginError::InvalidField {
                field: "brand_kit.typography",
                reason: "font family cannot contain NUL or control characters",
            });
        }
    }
    Ok(())
}

fn validate_font_sizes(font_sizes: &BTreeMap<String, f32>) -> Result<(), PluginError> {
    if font_sizes.len() > MAX_BRAND_KIT_FONT_SIZES {
        return Err(PluginError::InvalidField {
            field: "brand_kit.font_sizes",
            reason: "font_sizes exceeds maximum allowed entries (32)",
        });
    }
    for (key, size) in font_sizes {
        validate_brand_token_key(key, "brand_kit.font_sizes")?;
        if !size.is_finite() || *size < MIN_FONT_SIZE || *size > MAX_FONT_SIZE {
            return Err(PluginError::InvalidField {
                field: "brand_kit.font_sizes",
                reason: "font size must be finite and within [1.0, 1024.0]",
            });
        }
    }
    Ok(())
}

fn validate_voice_notes(notes: &str) -> Result<(), PluginError> {
    if notes.trim().is_empty() {
        return Err(PluginError::InvalidField {
            field: "brand_kit.voice_notes",
            reason: "voice_notes cannot be empty or whitespace when specified",
        });
    }
    let cap = MAX_BRAND_VOICE_NOTES_BYTES.min(MAX_VARIABLE_STRING_BYTES);
    if notes.len() > cap {
        return Err(PluginError::InvalidField {
            field: "brand_kit.voice_notes",
            reason: "voice_notes exceeds maximum allowed length (16 KiB)",
        });
    }
    if notes.contains('\0') {
        return Err(PluginError::InvalidField {
            field: "brand_kit.voice_notes",
            reason: "voice_notes cannot contain NUL bytes",
        });
    }
    Ok(())
}

fn build_upsert_variable_command(
    project: &Project,
    variable_id: VariableId,
    display_name: String,
    value: VariableValue,
    brand_kit_id: &str,
    plugin_id: &str,
    role: &str,
) -> Result<Command, PluginError> {
    let brand_ext_entry = serde_json::json!({
        "brand_kit_id": brand_kit_id,
        "plugin_id": plugin_id,
        "role": role,
    });

    let cmd = match project.variables.get(&variable_id) {
        Some(existing) => {
            let expected = value.value_type();
            let actual = existing.value_type();
            if actual != expected {
                return Err(PluginError::VariableTypeMismatch {
                    variable_id: variable_id.as_str().to_string(),
                    expected,
                    actual,
                });
            }
            let mut merged_ext = existing.ext.clone();
            merged_ext.insert(BRAND_KIT_EXT_NAMESPACE.to_string(), brand_ext_entry);
            Command::SetVariable {
                variable_id,
                value,
                ext: Some(merged_ext),
            }
        }
        None => {
            let mut ext = BTreeMap::new();
            ext.insert(BRAND_KIT_EXT_NAMESPACE.to_string(), brand_ext_entry);
            Command::DefineVariable {
                variable: Variable {
                    id: variable_id,
                    name: Some(display_name),
                    value,
                    ext,
                },
            }
        }
    };
    cmd.validate()?;
    Ok(cmd)
}

fn build_clear_and_detach_string_command(
    project: &Project,
    variable_id: VariableId,
) -> Result<Command, PluginError> {
    let existing = project
        .variables
        .get(&variable_id)
        .ok_or(PluginError::InvalidField {
            field: "brand_kit.variable",
            reason: "expected existing string variable to clear",
        })?;
    let actual = existing.value_type();
    if actual != zonda_doc::VariableType::String {
        return Err(PluginError::VariableTypeMismatch {
            variable_id: variable_id.as_str().to_string(),
            expected: zonda_doc::VariableType::String,
            actual,
        });
    }
    let mut cleaned_ext = existing.ext.clone();
    let _ = cleaned_ext.remove(BRAND_KIT_EXT_NAMESPACE);
    let cmd = Command::SetVariable {
        variable_id,
        value: VariableValue::String(String::new()),
        ext: Some(cleaned_ext),
    };
    cmd.validate()?;
    Ok(cmd)
}

#[derive(Deserialize)]
#[serde(untagged)]
enum BrandColorInput {
    Rgba(ColorRgba),
    Hex(String),
}

fn deserialize_palette<'de, D>(deserializer: D) -> Result<BTreeMap<String, ColorRgba>, D::Error>
where
    D: Deserializer<'de>,
{
    struct PaletteVisitor;

    impl<'de> Visitor<'de> for PaletteVisitor {
        type Value = BTreeMap<String, ColorRgba>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a map of palette color names to ColorRgba objects or `#RRGGBB[AA]` hex strings")
        }

        fn visit_map<M>(self, mut access: M) -> Result<Self::Value, M::Error>
        where
            M: MapAccess<'de>,
        {
            let mut map = BTreeMap::new();
            while let Some((key, raw_color)) = access.next_entry::<String, BrandColorInput>()? {
                if map.len() >= MAX_BRAND_KIT_COLORS {
                    return Err(de::Error::custom(
                        "brand_kit.palette exceeds maximum allowed color entries (64)",
                    ));
                }
                let color = match raw_color {
                    BrandColorInput::Rgba(rgba) => rgba,
                    BrandColorInput::Hex(hex) => {
                        parse_hex_color(&hex).map_err(de::Error::custom)?
                    }
                };
                if map.insert(key, color).is_some() {
                    return Err(de::Error::custom(
                        "duplicate color key in brand_kit.palette",
                    ));
                }
            }
            Ok(map)
        }
    }

    deserializer.deserialize_map(PaletteVisitor)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_dir_name_is_deterministic_safe_and_collision_free() {
        let a = brand_kit_pack_dir_name("acme.brand.studio").expect("valid id");
        let a_again = brand_kit_pack_dir_name("acme.brand.studio").expect("deterministic");
        assert_eq!(a, a_again);
        assert!(a.starts_with("brand-kit-acme-brand-studio-"));
        assert!(!a.contains('/') && !a.contains('\\') && !a.contains(".."));

        let b = brand_kit_pack_dir_name("acme-brand-studio").expect("distinct id");
        assert_ne!(a, b, "distinct ids with same slug must not collide");

        let upper = brand_kit_pack_dir_name("Acme.Brand.Studio").expect("case distinct");
        assert_ne!(a, upper, "case-distinct ids must not collide on case-insensitive FS");

        assert!(brand_kit_pack_dir_name("").is_err());
        assert!(brand_kit_pack_dir_name("  ").is_err());
        assert!(brand_kit_pack_dir_name("../escape").is_err());
        assert!(brand_kit_pack_dir_name("a/b").is_err());
        assert!(brand_kit_pack_dir_name("a b").is_err());
    }

    #[test]
    fn validate_optional_brand_logo_rejects_traversal_dir_and_symlinks() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let root = fs::canonicalize(tmp.path()).expect("canonical");
        let assets = root.join("assets");
        fs::create_dir_all(&assets).expect("mkdir assets");
        fs::write(assets.join("logo.png"), b"png").expect("write logo");

        assert!(validate_optional_brand_logo_within_root(&root, "assets/logo.png").is_ok());
        assert!(
            validate_optional_brand_logo_within_root(&root, "assets/future-logo.png").is_ok(),
            "missing optional logo path inside root is allowed"
        );
        assert!(validate_optional_brand_logo_within_root(&root, "assets").is_err());
        assert!(validate_optional_brand_logo_within_root(&root, "../escape.png").is_err());
        assert!(validate_optional_brand_logo_within_root(&root, "/etc/passwd").is_err());

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let outside = tempfile::TempDir::new().expect("outside");
            let secret = outside.path().join("secret.png");
            fs::write(&secret, b"secret").expect("write secret");
            symlink(&secret, assets.join("sym-file.png")).expect("symlink file");
            symlink(outside.path(), assets.join("sym-dir")).expect("symlink dir");
            symlink(assets.join("logo.png"), assets.join("intra.png")).expect("intra symlink");

            assert!(validate_optional_brand_logo_within_root(&root, "assets/sym-file.png").is_err());
            assert!(
                validate_optional_brand_logo_within_root(&root, "assets/sym-dir/secret.png")
                    .is_err()
            );
            assert!(validate_optional_brand_logo_within_root(&root, "assets/intra.png").is_err());
        }
    }
}
