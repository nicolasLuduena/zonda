use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use zonda_doc::{
    DocError, ParseLimits, Project, read_bounded_file, validate_bcp47_language_tag,
    validate_identifier, validate_json_depth, validate_label, validate_no_traversal,
    verify_existing_child_within_root, write_atomic,
};
use zonda_proto::{Command, Transaction};

use crate::error::PluginError;
use crate::manifest::PluginParseLimits;
use crate::registry::PluginSource;

/// Standard skills directory name under `<config_dir>/skills/` and `<project>/plugins/skills/`.
pub const SKILLS_DIR_NAME: &str = "skills";

/// Persisted per-user skill enable/disable state file under `<config_dir>/skills-state.json`.
pub const SKILLS_STATE_FILE_NAME: &str = "skills-state.json";

/// Current schema version for `skills-state.json`.
pub const SKILLS_STATE_SCHEMA_VERSION: u32 = 1;

/// Namespaced key under `Project.ext` storing optional per-project skill disable/enable overrides.
pub const SKILLS_EXT_NAMESPACE: &str = "zonda.skills";

/// Default maximum byte size allowed when loading untrusted `.md` Skill files (128 KiB).
pub const DEFAULT_MAX_SKILL_BYTES: usize = 128 * 1024;

/// Maximum byte size allowed for the YAML frontmatter header block of a `.md` Skill file (8 KiB).
pub const DEFAULT_MAX_SKILL_FRONTMATTER_BYTES: usize = 8 * 1024;

/// Maximum line count allowed inside a `.md` Skill frontmatter block.
pub const DEFAULT_MAX_SKILL_FRONTMATTER_LINES: usize = 64;

/// Maximum number of tags allowed in a single `.md` Skill frontmatter block.
pub const DEFAULT_MAX_SKILL_TAGS: usize = 32;

/// Maximum number of skill IDs stored in a disabled/enabled persistence set.
pub const DEFAULT_MAX_DISABLED_SKILLS: usize = 512;

/// Canonical Starter Skill ID for Hook Writer.
pub const SKILL_ID_HOOK_WRITER: &str = "hook-writer";

/// Canonical Starter Skill ID for Video → Reel + Carousel + Post Copy Repurposer.
pub const SKILL_ID_REPURPOSER: &str = "repurposer";

/// Canonical Starter Skill ID for Ad Variant Matrix.
pub const SKILL_ID_AD_VARIANT_MATRIX: &str = "ad-variant-matrix";

/// Canonical Starter Skill ID for Visual Brand QA.
pub const SKILL_ID_VISUAL_BRAND_QA: &str = "visual-brand-qa";

/// Canonical Starter Skill ID for Excalidraw-style Design Cheat Sheet layout & typography guidance.
pub const SKILL_ID_DESIGN_CHEAT_SHEET: &str = "design-cheat-sheet";

/// Canonical list of all five bundled Starter Skill IDs.
pub const BUILTIN_STARTER_SKILL_IDS: [&str; 5] = [
    SKILL_ID_HOOK_WRITER,
    SKILL_ID_REPURPOSER,
    SKILL_ID_AD_VARIANT_MATRIX,
    SKILL_ID_VISUAL_BRAND_QA,
    SKILL_ID_DESIGN_CHEAT_SHEET,
];

const MAX_SKILL_DESCRIPTION_BYTES: usize = 2048;
const DEFAULT_LOCALE: &str = "en";

/// Discovery tier / source provenance for a resolved Markdown Skill (ordered lowest to highest precedence).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillSource {
    #[serde(rename = "builtin")]
    Builtin,
    Global,
    Project,
}

impl From<SkillSource> for PluginSource {
    fn from(source: SkillSource) -> Self {
        match source {
            SkillSource::Builtin => Self::BuiltIn,
            SkillSource::Global => Self::Global,
            SkillSource::Project => Self::ProjectLocal,
        }
    }
}

impl From<PluginSource> for SkillSource {
    fn from(source: PluginSource) -> Self {
        match source {
            PluginSource::BuiltIn => Self::Builtin,
            PluginSource::Global => Self::Global,
            PluginSource::ProjectLocal => Self::Project,
        }
    }
}

/// Target persistence scope when toggling a Skill's enabled/disabled state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillStateScope {
    /// Persisted per-user in `<config_dir>/skills-state.json`.
    #[default]
    Global,
    /// Persisted per-project in `zonda.json` `ext["zonda.skills"]`.
    Project,
}

/// Localized content variant for a bundled multi-locale Starter Skill (keyed by BCP-47 tag).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalizedSkillVariant {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    pub body: String,
    pub raw_markdown: String,
}

impl LocalizedSkillVariant {
    pub fn validate(&self) -> Result<(), PluginError> {
        let Self {
            name,
            description,
            body,
            raw_markdown,
        } = self;
        validate_label(name, "skill.localized.name")?;
        if let Some(desc) = description {
            validate_description(desc)?;
        }
        validate_markdown_body(body, "skill.localized.body")?;
        validate_markdown_body(raw_markdown, "skill.localized.raw_markdown")?;
        Ok(())
    }
}

/// Borrowed view of a [`MarkdownSkill`] resolved for a requested BCP-47 locale tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalizedSkillView<'a> {
    pub locale: &'a str,
    pub name: &'a str,
    pub description: Option<&'a str>,
    pub body: &'a str,
    pub raw_markdown: &'a str,
}

/// Parsed, validated Markdown Skill (`.md`) with optional YAML frontmatter and BCP-47 locale variants.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MarkdownSkill {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub locale: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    pub body: String,
    pub raw_markdown: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub localized: BTreeMap<String, LocalizedSkillVariant>,
}

impl MarkdownSkill {
    /// Parses and validates an untrusted `.md` skill byte slice enforcing `max_bytes` before decoding.
    pub fn parse_bytes(
        bytes: &[u8],
        fallback_id: Option<&str>,
        max_bytes: usize,
    ) -> Result<Self, PluginError> {
        if bytes.len() > max_bytes {
            return Err(PluginError::SkillTooLarge {
                actual: bytes.len() as u64,
                max: max_bytes,
            });
        }
        let text =
            std::str::from_utf8(bytes).map_err(|source| PluginError::InvalidUtf8 { source })?;
        Self::parse_str_inner(text, fallback_id)
    }

    /// Parses and validates a UTF-8 `.md` skill string using [`DEFAULT_MAX_SKILL_BYTES`].
    pub fn parse_str(input: &str, fallback_id: Option<&str>) -> Result<Self, PluginError> {
        Self::parse_bytes(input.as_bytes(), fallback_id, DEFAULT_MAX_SKILL_BYTES)
    }

    fn parse_str_inner(input: &str, fallback_id: Option<&str>) -> Result<Self, PluginError> {
        if input.contains('\0') {
            return Err(PluginError::MalformedSkill {
                reason: "skill markdown cannot contain NUL bytes".to_string(),
            });
        }

        let (frontmatter, body_slice) = split_frontmatter(input)?;
        let parsed_fm = match frontmatter {
            Some(raw_fm) => parse_frontmatter(raw_fm)?,
            None => ParsedFrontmatter::default(),
        };

        let id = match parsed_fm.id {
            Some(explicit) => explicit,
            None => match fallback_id {
                Some(stem) => stem.to_string(),
                None => {
                    return Err(PluginError::InvalidField {
                        field: "skill.id",
                        reason: "skill must specify an `id` in frontmatter or filename",
                    });
                }
            },
        };
        validate_skill_id(&id)?;

        let body = body_slice.trim().to_string();
        let name = match parsed_fm.name {
            Some(explicit) => explicit,
            None => extract_first_heading(&body).unwrap_or_else(|| id.clone()),
        };

        let skill = Self {
            id,
            name,
            description: parsed_fm.description,
            version: parsed_fm.version,
            locale: parsed_fm.locale,
            tags: parsed_fm.tags,
            body,
            raw_markdown: input.to_string(),
            localized: BTreeMap::new(),
        };
        skill.validate()?;
        Ok(skill)
    }

    /// Validates every field of this [`MarkdownSkill`] exhaustively.
    pub fn validate(&self) -> Result<(), PluginError> {
        let Self {
            id,
            name,
            description,
            version,
            locale,
            tags,
            body,
            raw_markdown,
            localized,
        } = self;

        validate_skill_id(id)?;
        validate_label(name, "skill.name")?;
        if let Some(desc) = description {
            validate_description(desc)?;
        }
        if let Some(ver) = version {
            validate_label(ver, "skill.version")?;
        }
        if let Some(loc) = locale {
            validate_bcp47_language_tag(loc)?;
        }
        if tags.len() > DEFAULT_MAX_SKILL_TAGS {
            return Err(PluginError::InvalidField {
                field: "skill.tags",
                reason: "skill exceeds maximum allowed tag count",
            });
        }
        for tag in tags {
            validate_label(tag, "skill.tags")?;
        }
        validate_markdown_body(body, "skill.body")?;
        validate_markdown_body(raw_markdown, "skill.raw_markdown")?;
        for (tag, variant) in localized {
            validate_bcp47_language_tag(tag)?;
            variant.validate()?;
        }
        Ok(())
    }

    /// Resolves localized content for an arbitrary BCP-47 language tag (exact -> primary subtag -> `"en"`).
    ///
    /// For single-file global/project overrides (where `localized` is empty), this always returns
    /// the override's own content so overrides take precedence across every Project locale.
    pub fn for_locale(&self, bcp47_tag: &str) -> LocalizedSkillView<'_> {
        if !self.localized.is_empty() {
            let normalized = bcp47_tag.trim().replace('_', "-").to_ascii_lowercase();
            if let Some((matched_key, variant)) = self.find_localized_exact(&normalized) {
                return LocalizedSkillView {
                    locale: matched_key,
                    name: &variant.name,
                    description: variant.description.as_deref(),
                    body: &variant.body,
                    raw_markdown: &variant.raw_markdown,
                };
            }
            if let Some((primary, _)) = normalized.split_once('-')
                && let Some((matched_key, variant)) = self.find_localized_exact(primary)
            {
                return LocalizedSkillView {
                    locale: matched_key,
                    name: &variant.name,
                    description: variant.description.as_deref(),
                    body: &variant.body,
                    raw_markdown: &variant.raw_markdown,
                };
            }
            if let Some((matched_key, variant)) = self.find_localized_exact(DEFAULT_LOCALE) {
                return LocalizedSkillView {
                    locale: matched_key,
                    name: &variant.name,
                    description: variant.description.as_deref(),
                    body: &variant.body,
                    raw_markdown: &variant.raw_markdown,
                };
            }
        }

        LocalizedSkillView {
            locale: self.locale.as_deref().unwrap_or(DEFAULT_LOCALE),
            name: &self.name,
            description: self.description.as_deref(),
            body: &self.body,
            raw_markdown: &self.raw_markdown,
        }
    }

    /// Materializes a copy of this skill with top-level `name`, `description`, `locale`, `body`,
    /// and `raw_markdown` resolved for `bcp47_tag`.
    pub fn with_locale(&self, bcp47_tag: &str) -> Self {
        let view = self.for_locale(bcp47_tag);
        let mut cloned = self.clone();
        cloned.name = view.name.to_string();
        cloned.description = view.description.map(str::to_string);
        cloned.locale = Some(view.locale.to_string());
        cloned.body = view.body.to_string();
        cloned.raw_markdown = view.raw_markdown.to_string();
        cloned
    }

    fn find_localized_exact(&self, target_lower: &str) -> Option<(&str, &LocalizedSkillVariant)> {
        self.localized.iter().find_map(|(k, v)| {
            if k.eq_ignore_ascii_case(target_lower) {
                Some((k.as_str(), v))
            } else {
                None
            }
        })
    }
}

/// Resolved Markdown Skill paired with its winning source provenance and effective enabled/disabled state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResolvedSkill {
    pub skill: MarkdownSkill,
    pub source: SkillSource,
    pub enabled: bool,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub disabled_by_global: bool,
    #[serde(default)]
    pub disabled_by_project: Option<bool>,
}

impl ResolvedSkill {
    /// Returns a copy of this resolved skill with its inner [`MarkdownSkill`] localized for `bcp47_tag`.
    pub fn with_locale(&self, bcp47_tag: &str) -> Self {
        Self {
            skill: self.skill.with_locale(bcp47_tag),
            source: self.source,
            enabled: self.enabled,
            path: self.path.clone(),
            disabled_by_global: self.disabled_by_global,
            disabled_by_project: self.disabled_by_project,
        }
    }
}

/// Persisted per-user skill enable/disable flags stored in `<config_dir>/skills-state.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GlobalSkillsState {
    pub schema_version: u32,
    #[serde(default)]
    pub disabled: BTreeSet<String>,
}

impl Default for GlobalSkillsState {
    fn default() -> Self {
        Self::empty()
    }
}

impl GlobalSkillsState {
    pub fn empty() -> Self {
        Self {
            schema_version: SKILLS_STATE_SCHEMA_VERSION,
            disabled: BTreeSet::new(),
        }
    }

    pub fn validate(&self) -> Result<(), PluginError> {
        let Self {
            schema_version,
            disabled,
        } = self;

        if *schema_version != SKILLS_STATE_SCHEMA_VERSION {
            return Err(PluginError::UnsupportedSchemaVersion {
                found: *schema_version,
                expected: SKILLS_STATE_SCHEMA_VERSION,
            });
        }
        if disabled.len() > DEFAULT_MAX_DISABLED_SKILLS {
            return Err(PluginError::InvalidField {
                field: "skills_state.disabled",
                reason: "disabled skill set exceeds maximum allowed entries",
            });
        }
        for id in disabled {
            validate_skill_id(id)?;
        }
        Ok(())
    }

    pub fn is_disabled(&self, skill_id: &str) -> bool {
        self.disabled.contains(skill_id)
    }

    /// Sets whether `skill_id` is enabled (`true`) or disabled (`false`) in per-user state.
    pub fn set_enabled(&mut self, skill_id: &str, enabled: bool) -> Result<(), PluginError> {
        validate_skill_id(skill_id)?;
        if enabled {
            self.disabled.remove(skill_id);
        } else {
            if !self.disabled.contains(skill_id)
                && self.disabled.len() >= DEFAULT_MAX_DISABLED_SKILLS
            {
                return Err(PluginError::InvalidField {
                    field: "skills_state.disabled",
                    reason: "disabled skill set exceeds maximum allowed entries",
                });
            }
            self.disabled.insert(skill_id.to_string());
        }
        Ok(())
    }

    /// Loads `<config_dir>/skills-state.json` using [`PluginParseLimits::default`].
    /// Returns [`GlobalSkillsState::empty`] when `config_dir` or `skills-state.json` does not exist.
    pub fn load(config_dir: &Path) -> Result<Self, PluginError> {
        Self::load_with_limits(config_dir, PluginParseLimits::default())
    }

    /// Loads `<config_dir>/skills-state.json` with explicit pre-decode bounds and canonical path guards.
    pub fn load_with_limits(
        config_dir: &Path,
        limits: PluginParseLimits,
    ) -> Result<Self, PluginError> {
        validate_no_traversal(config_dir).map_err(|_| PluginError::PathTraversal {
            path: config_dir.to_path_buf(),
        })?;

        if !config_dir.exists() {
            return Ok(Self::empty());
        }

        let canonical_cfg = fs::canonicalize(config_dir).map_err(|source| PluginError::Io {
            path: config_dir.to_path_buf(),
            source,
        })?;
        if !canonical_cfg.is_dir() {
            return Err(PluginError::Doc(DocError::NotADirectory {
                path: canonical_cfg,
            }));
        }

        let Some(state_path) =
            verify_existing_child_within_root(&canonical_cfg, SKILLS_STATE_FILE_NAME)?
        else {
            return Ok(Self::empty());
        };
        if !state_path.is_file() {
            return Err(PluginError::InvalidField {
                field: "skills_state",
                reason: "skills-state.json exists but is not a regular file",
            });
        }

        let doc_limits = ParseLimits {
            max_bytes: limits.max_bytes,
            max_depth: limits.max_depth,
        };
        let bytes = read_bounded_file(&state_path, doc_limits).map_err(|err| match err {
            DocError::FileTooLarge { actual, max } => PluginError::ManifestTooLarge { actual, max },
            other => PluginError::Doc(other),
        })?;

        if let Err(err) = validate_json_depth(&bytes, limits.max_depth) {
            return match err {
                DocError::NestingTooDeep { max_depth } => {
                    Err(PluginError::NestingTooDeep { max_depth })
                }
                other => Err(PluginError::Doc(other)),
            };
        }

        let text =
            std::str::from_utf8(&bytes).map_err(|source| PluginError::InvalidUtf8 { source })?;
        let state: Self =
            serde_json::from_str(text).map_err(|source| PluginError::MalformedJson { source })?;
        state.validate()?;
        Ok(state)
    }

    /// Atomically persists `<config_dir>/skills-state.json` with deterministic formatting.
    pub fn save(&self, config_dir: &Path) -> Result<PathBuf, PluginError> {
        validate_no_traversal(config_dir).map_err(|_| PluginError::PathTraversal {
            path: config_dir.to_path_buf(),
        })?;
        self.validate()?;

        fs::create_dir_all(config_dir).map_err(|source| PluginError::Io {
            path: config_dir.to_path_buf(),
            source,
        })?;
        let canonical_cfg = fs::canonicalize(config_dir).map_err(|source| PluginError::Io {
            path: config_dir.to_path_buf(),
            source,
        })?;
        if !canonical_cfg.is_dir() {
            return Err(PluginError::Doc(DocError::NotADirectory {
                path: canonical_cfg,
            }));
        }

        let candidate = canonical_cfg.join(SKILLS_STATE_FILE_NAME);
        if let Ok(meta) = fs::symlink_metadata(&candidate)
            && meta.file_type().is_symlink()
        {
            return Err(PluginError::PathTraversal { path: candidate });
        }
        if let Some(existing) =
            verify_existing_child_within_root(&canonical_cfg, SKILLS_STATE_FILE_NAME)?
            && !existing.is_file()
        {
            return Err(PluginError::InvalidField {
                field: "skills_state",
                reason: "skills-state.json exists but is not a regular file",
            });
        }

        let mut rendered = serde_json::to_string_pretty(self)
            .map_err(|source| PluginError::MalformedJson { source })?;
        rendered.push('\n');

        let saved = write_atomic(&canonical_cfg, SKILLS_STATE_FILE_NAME, rendered.as_bytes())?;
        Ok(saved)
    }
}

/// Optional per-project skill state stored under `Project.ext["zonda.skills"]`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectSkillsExt {
    #[serde(default)]
    pub disabled: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub enabled: BTreeSet<String>,
}

impl ProjectSkillsExt {
    pub fn validate(&self) -> Result<(), PluginError> {
        let Self { disabled, enabled } = self;
        if disabled.len() > DEFAULT_MAX_DISABLED_SKILLS
            || enabled.len() > DEFAULT_MAX_DISABLED_SKILLS
        {
            return Err(PluginError::InvalidField {
                field: "zonda.skills",
                reason: "project skill state exceeds maximum allowed entries",
            });
        }
        for id in disabled {
            validate_skill_id(id)?;
            if enabled.contains(id) {
                return Err(PluginError::InvalidField {
                    field: "zonda.skills",
                    reason: "skill id cannot appear in both disabled and enabled sets",
                });
            }
        }
        for id in enabled {
            validate_skill_id(id)?;
        }
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        self.disabled.is_empty() && self.enabled.is_empty()
    }

    /// Returns `Some(true)` if explicitly disabled in this project, `Some(false)` if explicitly
    /// enabled in this project (overriding global disable), or `None` if inheriting global state.
    pub fn disabled_override(&self, skill_id: &str) -> Option<bool> {
        if self.disabled.contains(skill_id) {
            Some(true)
        } else if self.enabled.contains(skill_id) {
            Some(false)
        } else {
            None
        }
    }
}

/// Reads and validates `Project.ext["zonda.skills"]` from a loaded [`Project`] document.
pub fn read_project_skills_ext(project: &Project) -> Result<Option<ProjectSkillsExt>, PluginError> {
    let Some(value) = project.ext.get(SKILLS_EXT_NAMESPACE) else {
        return Ok(None);
    };
    let parsed: ProjectSkillsExt = serde_json::from_value(value.clone())
        .map_err(|source| PluginError::MalformedJson { source })?;
    parsed.validate()?;
    Ok(Some(parsed))
}

/// Emits a typed `zonda-proto` [`Command::SetProjectExt`] toggling `skill_id` in
/// `Project.ext["zonda.skills"]` without mutating `zonda-doc` directly (ADR-0001).
pub fn build_set_project_skill_enabled_command(
    project: &Project,
    skill_id: &str,
    enabled: bool,
    global_disabled: bool,
) -> Result<Command, PluginError> {
    validate_skill_id(skill_id)?;
    let mut state = read_project_skills_ext(project)?.unwrap_or_default();

    if enabled {
        state.disabled.remove(skill_id);
        if global_disabled {
            if !state.enabled.contains(skill_id) && state.enabled.len() >= DEFAULT_MAX_DISABLED_SKILLS
            {
                return Err(PluginError::InvalidField {
                    field: "zonda.skills.enabled",
                    reason: "project enabled skill override set exceeds maximum allowed entries",
                });
            }
            state.enabled.insert(skill_id.to_string());
        } else {
            state.enabled.remove(skill_id);
        }
    } else {
        state.enabled.remove(skill_id);
        if !state.disabled.contains(skill_id) && state.disabled.len() >= DEFAULT_MAX_DISABLED_SKILLS
        {
            return Err(PluginError::InvalidField {
                field: "zonda.skills.disabled",
                reason: "project disabled skill override set exceeds maximum allowed entries",
            });
        }
        state.disabled.insert(skill_id.to_string());
    }

    state.validate()?;
    let value = if state.is_empty() {
        None
    } else {
        Some(serde_json::to_value(&state).map_err(|source| PluginError::MalformedJson { source })?)
    };

    let cmd = Command::SetProjectExt {
        namespace: SKILLS_EXT_NAMESPACE.to_string(),
        value,
    };
    cmd.validate()?;
    Ok(cmd)
}

/// Builds a validated atomic `zonda-proto` [`Transaction`] persisting a per-project skill toggle
/// under `Project.ext["zonda.skills"]`.
pub fn build_set_project_skill_enabled_transaction(
    project: &Project,
    skill_id: &str,
    enabled: bool,
    global_disabled: bool,
) -> Result<Transaction, PluginError> {
    let cmd = build_set_project_skill_enabled_command(project, skill_id, enabled, global_disabled)?;
    let action = if enabled { "Enable" } else { "Disable" };
    let tx = Transaction::new(format!("{action} project skill {skill_id}"), vec![cmd])?;
    Ok(tx)
}

/// Validates a canonical Markdown Skill identifier, rejecting path traversal, path separators,
/// whitespace, leading/trailing dots, and control characters.
pub fn validate_skill_id(id: &str) -> Result<(), PluginError> {
    validate_identifier(id, "skill.id")?;
    if id.contains("..")
        || id.contains('/')
        || id.contains('\\')
        || id.starts_with('.')
        || id.ends_with('.')
        || id.chars().any(char::is_whitespace)
    {
        return Err(PluginError::InvalidField {
            field: "skill.id",
            reason: "skill id cannot contain path separators, traversal segments, leading/trailing dots, or whitespace",
        });
    }
    Ok(())
}

fn validate_description(desc: &str) -> Result<(), PluginError> {
    if desc.contains('\0') {
        return Err(PluginError::InvalidField {
            field: "skill.description",
            reason: "description cannot contain NUL bytes",
        });
    }
    if desc.len() > MAX_SKILL_DESCRIPTION_BYTES {
        return Err(PluginError::InvalidField {
            field: "skill.description",
            reason: "description exceeds maximum allowed length",
        });
    }
    Ok(())
}

fn validate_markdown_body(body: &str, field: &'static str) -> Result<(), PluginError> {
    if body.contains('\0') {
        return Err(PluginError::InvalidField {
            field,
            reason: "skill markdown cannot contain NUL bytes",
        });
    }
    if !body.chars().any(|c| !c.is_whitespace() && !c.is_control()) {
        return Err(PluginError::InvalidField {
            field,
            reason: "skill markdown body cannot be empty",
        });
    }
    Ok(())
}

#[derive(Default)]
struct ParsedFrontmatter {
    id: Option<String>,
    name: Option<String>,
    description: Option<String>,
    version: Option<String>,
    locale: Option<String>,
    tags: Vec<String>,
}

fn split_frontmatter(input: &str) -> Result<(Option<&str>, &str), PluginError> {
    let rest = if let Some(after) = input.strip_prefix("---\n") {
        after
    } else if let Some(after) = input.strip_prefix("---\r\n") {
        after
    } else {
        return Ok((None, input));
    };

    let mut offset: usize = 0;
    let mut line_count: usize = 0;
    for raw_line in rest.split_inclusive('\n') {
        line_count = line_count.saturating_add(1);
        let line_no_nl = raw_line.trim_end_matches(['\r', '\n']);
        if line_no_nl == "---" {
            let fm_slice = rest.get(..offset).ok_or_else(|| PluginError::MalformedSkill {
                reason: "frontmatter slice boundary error".to_string(),
            })?;
            let after_close = offset.saturating_add(raw_line.len());
            let body_slice = rest.get(after_close..).unwrap_or("");
            return Ok((Some(fm_slice), body_slice));
        }
        offset = offset.saturating_add(raw_line.len());
        if offset > DEFAULT_MAX_SKILL_FRONTMATTER_BYTES
            || line_count > DEFAULT_MAX_SKILL_FRONTMATTER_LINES
        {
            return Err(PluginError::MalformedSkill {
                reason: "skill frontmatter exceeds size or line bounds".to_string(),
            });
        }
    }

    // Handle closing `---` on the final line without a trailing newline.
    let trailing = rest.get(offset..).unwrap_or("");
    if trailing.trim_end_matches('\r') == "---" {
        let fm_slice = rest.get(..offset).unwrap_or("");
        return Ok((Some(fm_slice), ""));
    }

    Err(PluginError::MalformedSkill {
        reason: "unclosed YAML frontmatter delimiter (`---`)".to_string(),
    })
}

fn parse_frontmatter(raw: &str) -> Result<ParsedFrontmatter, PluginError> {
    let mut out = ParsedFrontmatter::default();
    let mut in_tags_list = false;
    let mut seen_keys = BTreeSet::new();

    for raw_line in raw.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }

        if let Some(item_raw) = trimmed.strip_prefix("- ") {
            if !in_tags_list {
                return Err(PluginError::MalformedSkill {
                    reason: "unexpected YAML list item outside `tags`".to_string(),
                });
            }
            if out.tags.len() >= DEFAULT_MAX_SKILL_TAGS {
                return Err(PluginError::InvalidField {
                    field: "skill.tags",
                    reason: "skill exceeds maximum allowed tag count",
                });
            }
            let item = parse_scalar(item_raw.trim())?;
            out.tags.push(item);
            continue;
        }

        in_tags_list = false;
        let Some((key_raw, val_raw)) = trimmed.split_once(':') else {
            return Err(PluginError::MalformedSkill {
                reason: format!("malformed frontmatter line (missing `:`): `{trimmed}`"),
            });
        };
        let key = key_raw.trim();
        let val = val_raw.trim();

        if !seen_keys.insert(key.to_string()) {
            return Err(PluginError::MalformedSkill {
                reason: format!("duplicate frontmatter key `{key}`"),
            });
        }

        match key {
            "id" => out.id = Some(parse_scalar(val)?),
            "name" => out.name = Some(parse_scalar(val)?),
            "description" => out.description = Some(parse_scalar(val)?),
            "version" => out.version = Some(parse_scalar(val)?),
            "locale" => out.locale = Some(parse_scalar(val)?),
            "tags" => {
                if val.is_empty() {
                    in_tags_list = true;
                } else {
                    out.tags = parse_inline_list(val)?;
                }
            }
            other => {
                return Err(PluginError::MalformedSkill {
                    reason: format!("unsupported frontmatter key `{other}`"),
                });
            }
        }
    }

    Ok(out)
}

fn parse_scalar(raw: &str) -> Result<String, PluginError> {
    if raw.is_empty() {
        return Err(PluginError::MalformedSkill {
            reason: "frontmatter scalar value cannot be empty".to_string(),
        });
    }

    if let Some(rest) = raw.strip_prefix('"') {
        let Some(inner) = rest.strip_suffix('"') else {
            return Err(PluginError::MalformedSkill {
                reason: "unclosed double-quoted frontmatter value".to_string(),
            });
        };
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                match chars.next() {
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => {
                        return Err(PluginError::MalformedSkill {
                            reason: "dangling escape in double-quoted frontmatter value"
                                .to_string(),
                        });
                    }
                }
            } else {
                out.push(ch);
            }
        }
        return Ok(out);
    }

    if let Some(rest) = raw.strip_prefix('\'') {
        let Some(inner) = rest.strip_suffix('\'') else {
            return Err(PluginError::MalformedSkill {
                reason: "unclosed single-quoted frontmatter value".to_string(),
            });
        };
        return Ok(inner.replace("''", "'"));
    }

    Ok(raw.to_string())
}

fn parse_inline_list(raw: &str) -> Result<Vec<String>, PluginError> {
    let Some(rest) = raw.strip_prefix('[') else {
        return Err(PluginError::MalformedSkill {
            reason: "inline `tags` list must start with `[`".to_string(),
        });
    };
    let Some(inner) = rest.strip_suffix(']') else {
        return Err(PluginError::MalformedSkill {
            reason: "unclosed inline `tags` list (missing `]`)".to_string(),
        });
    };

    let mut items = Vec::new();
    let trimmed = inner.trim();
    if trimmed.is_empty() {
        return Ok(items);
    }

    for part in trimmed.split(',') {
        let item_raw = part.trim();
        if item_raw.is_empty() {
            return Err(PluginError::MalformedSkill {
                reason: "empty entry in inline `tags` list".to_string(),
            });
        }
        if items.len() >= DEFAULT_MAX_SKILL_TAGS {
            return Err(PluginError::InvalidField {
                field: "skill.tags",
                reason: "skill exceeds maximum allowed tag count",
            });
        }
        items.push(parse_scalar(item_raw)?);
    }

    Ok(items)
}

fn extract_first_heading(body: &str) -> Option<String> {
    for line in body.lines() {
        let trimmed = line.trim();
        if let Some(heading) = trimmed.strip_prefix("# ") {
            let clean = heading.trim();
            if !clean.is_empty() {
                return Some(clean.to_string());
            }
        }
    }
    None
}
