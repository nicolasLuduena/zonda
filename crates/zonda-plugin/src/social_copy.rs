use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use unicode_segmentation::UnicodeSegmentation;
use zonda_doc::{
    CopyDoc, DocError, MAX_COPY_DOCS_PER_PROJECT, Project, validate_bcp47_language_tag,
    validate_copy_doc_content, validate_copy_doc_path, validate_identifier, validate_json_depth,
    validate_label,
};
use zonda_proto::{Command, Transaction};

use crate::error::PluginError;
use crate::manifest::{
    PLUGIN_MANIFEST_SCHEMA_VERSION, PluginParseLimits, validate_plugin_identifier,
};
use crate::registry::PluginSource;

/// Standard manifest filename inside a Social Copy Helpers pack subdirectory
/// (`<plugins>/<pack>/social-copy.json`).
pub const SOCIAL_COPY_MANIFEST_FILE_NAME: &str = "social-copy.json";

/// Maximum number of platform copy guides allowed inside a single Social Copy Helpers manifest.
pub const MAX_COPY_GUIDES_PER_MANIFEST: usize = 64;

/// Maximum number of starter copy templates allowed inside a single Social Copy Helpers manifest.
pub const MAX_COPY_TEMPLATES_PER_MANIFEST: usize = 64;

/// Maximum UTF-8 byte length allowed for a single starter Markdown template body (64 KiB).
pub const MAX_COPY_TEMPLATE_BODY_BYTES: usize = 64 * 1024;

/// Maximum number of localized template bodies allowed per [`CopyTemplate`].
pub const MAX_COPY_TEMPLATE_LOCALES: usize = 32;

/// Maximum allowed `max_graphemes` value on a [`PlatformCopyGuide`].
pub const MAX_COPY_GUIDE_CHAR_LIMIT: usize = 100_000;

/// Maximum allowed `max_hashtags` value on a [`PlatformCopyGuide`].
pub const MAX_COPY_GUIDE_HASHTAG_LIMIT: usize = 100;

/// Maximum UTF-8 byte length allowed for guide notes or template descriptions.
pub const MAX_COPY_HELPER_NOTES_BYTES: usize = 2048;

/// Default soft warning percentage when `warn_at_graphemes` is omitted on a [`PlatformCopyGuide`].
pub const DEFAULT_COPY_WARN_PERCENT: usize = 85;

/// Declarative character-limit and copy-lint guide for a target social platform
/// (strictly outside `zonda-doc` Core, ADR-0001).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlatformCopyGuide {
    /// Stable platform guide identifier (e.g. `"tiktok"`, `"instagram-reels"`, `"linkedin"`).
    pub platform_id: String,
    /// Human-readable guide label (e.g. `"TikTok Caption"`).
    pub name: String,
    /// Hard maximum Unicode extended grapheme cluster count allowed by the platform.
    pub max_graphemes: usize,
    /// Optional soft warning threshold in graphemes (defaults to 85% of `max_graphemes`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warn_at_graphemes: Option<usize>,
    /// Optional hook / above-the-fold preview limit in graphemes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hook_max_graphemes: Option<usize>,
    /// Optional maximum recommended hashtag count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_hashtags: Option<usize>,
    /// Whether a Call-To-Action (CTA) section or prompt is recommended.
    #[serde(default)]
    pub recommend_cta: bool,
    /// Optional authoring guidance notes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

impl PlatformCopyGuide {
    /// Returns the effective soft warning threshold in Unicode grapheme clusters.
    pub fn effective_warn_at_graphemes(&self) -> usize {
        match self.warn_at_graphemes {
            Some(explicit) => explicit,
            None => self
                .max_graphemes
                .saturating_mul(DEFAULT_COPY_WARN_PERCENT)
                .saturating_div(100)
                .max(1)
                .min(self.max_graphemes),
        }
    }

    /// Validates all fields of this [`PlatformCopyGuide`] exhaustively.
    pub fn validate(&self) -> Result<(), PluginError> {
        let Self {
            platform_id,
            name,
            max_graphemes,
            warn_at_graphemes,
            hook_max_graphemes,
            max_hashtags,
            recommend_cta,
            notes,
        } = self;

        let _ = recommend_cta;

        validate_plugin_identifier(platform_id, "copy_guide.platform_id")?;
        validate_label(name, "copy_guide.name")?;

        if *max_graphemes == 0 || *max_graphemes > MAX_COPY_GUIDE_CHAR_LIMIT {
            return Err(PluginError::InvalidField {
                field: "copy_guide.max_graphemes",
                reason: "max_graphemes must be between 1 and 100000",
            });
        }
        if let Some(warn_at) = *warn_at_graphemes
            && (warn_at == 0 || warn_at > *max_graphemes)
        {
            return Err(PluginError::InvalidField {
                field: "copy_guide.warn_at_graphemes",
                reason: "warn_at_graphemes must be in 1..=max_graphemes",
            });
        }
        if let Some(hook_max) = *hook_max_graphemes
            && (hook_max == 0 || hook_max > *max_graphemes)
        {
            return Err(PluginError::InvalidField {
                field: "copy_guide.hook_max_graphemes",
                reason: "hook_max_graphemes must be in 1..=max_graphemes",
            });
        }
        if let Some(hashtag_max) = *max_hashtags
            && hashtag_max > MAX_COPY_GUIDE_HASHTAG_LIMIT
        {
            return Err(PluginError::InvalidField {
                field: "copy_guide.max_hashtags",
                reason: "max_hashtags exceeds maximum allowed limit (100)",
            });
        }
        if let Some(text) = notes {
            validate_optional_notes(text, "copy_guide.notes")?;
        }
        Ok(())
    }

    /// Evaluates UTF-8/grapheme character limits and copy-lint checks for `content` against this guide.
    pub fn evaluate(
        &self,
        plugin_id: &str,
        source: PluginSource,
        content: &str,
    ) -> Result<CopyGuideEvaluation, PluginError> {
        self.validate()?;
        validate_plugin_identifier(plugin_id, "plugin.id")?;
        validate_copy_doc_content(content)?;

        let grapheme_count = count_graphemes(content);
        let utf8_byte_count = content.len();
        let limit = self.max_graphemes;
        let warn_at = self.effective_warn_at_graphemes();
        let remaining_count = limit.saturating_sub(grapheme_count);
        let overflow_count = grapheme_count.saturating_sub(limit);

        let mut diagnostics = Vec::new();
        let status = if grapheme_count > limit {
            diagnostics.push(CopyLintDiagnostic {
                code: CopyLintCode::CharacterLimitOverflow,
                severity: CopyLintSeverity::Error,
                message: format!(
                    "Copy exceeds {} limit by {} grapheme(s) ({}/{})",
                    self.name, overflow_count, grapheme_count, limit
                ),
            });
            CopyLimitStatus::Overflow
        } else if grapheme_count >= warn_at {
            diagnostics.push(CopyLintDiagnostic {
                code: CopyLintCode::CharacterLimitWarning,
                severity: CopyLintSeverity::Warning,
                message: format!(
                    "Copy is nearing {} limit ({}/{}; {} remaining)",
                    self.name, grapheme_count, limit, remaining_count
                ),
            });
            CopyLimitStatus::Warning
        } else {
            CopyLimitStatus::Ok
        };

        let hook_grapheme_count = measure_hook_graphemes(content);
        if let Some(hook_limit) = self.hook_max_graphemes
            && hook_grapheme_count > hook_limit
        {
            diagnostics.push(CopyLintDiagnostic {
                code: CopyLintCode::HookExceedsFoldLimit,
                severity: CopyLintSeverity::Warning,
                message: format!(
                    "Opening hook exceeds fold preview limit ({hook_grapheme_count}/{hook_limit} graphemes)"
                ),
            });
        }

        let hashtag_count = count_hashtags(content);
        if let Some(max_tags) = self.max_hashtags
            && hashtag_count > max_tags
        {
            diagnostics.push(CopyLintDiagnostic {
                code: CopyLintCode::HashtagCountExceeded,
                severity: CopyLintSeverity::Warning,
                message: format!(
                    "Hashtag count exceeds recommended limit for {} ({hashtag_count}/{max_tags})",
                    self.name
                ),
            });
        }

        let has_cta = detect_cta(content);
        if self.recommend_cta && !has_cta {
            diagnostics.push(CopyLintDiagnostic {
                code: CopyLintCode::MissingCta,
                severity: CopyLintSeverity::Info,
                message: format!("Consider adding a clear call-to-action (CTA) for {}", self.name),
            });
        }

        Ok(CopyGuideEvaluation {
            platform_id: self.platform_id.clone(),
            guide_name: self.name.clone(),
            plugin_id: plugin_id.to_string(),
            source,
            grapheme_count,
            utf8_byte_count,
            limit,
            warn_at,
            remaining_count,
            overflow_count,
            status,
            hook_grapheme_count,
            hook_limit: self.hook_max_graphemes,
            hashtag_count,
            max_hashtags: self.max_hashtags,
            has_cta,
            diagnostics,
        })
    }
}

/// Structural category for a starter Markdown [`CopyTemplate`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CopyTemplateKind {
    Hook,
    Caption,
    Carousel,
    Post,
    Script,
}

/// Declarative starter Markdown copy template (hooks, captions, carousel slide copy, posts)
/// supporting arbitrary BCP-47 locale overrides without hardcoded language enums.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CopyTemplate {
    /// Stable template identifier (e.g. `"tiktok-hook-caption"`).
    pub id: String,
    /// Human-readable template title.
    pub name: String,
    /// Associated target platform guide ID (e.g. `"tiktok"`).
    pub platform_id: String,
    /// Structural template category.
    pub kind: CopyTemplateKind,
    /// Default project-relative POSIX path strictly under `docs/` ending with `.md`.
    pub default_path: String,
    /// Default fallback Markdown body.
    pub default_body: String,
    /// Optional localized Markdown bodies keyed by arbitrary BCP-47 language tags.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub localized_bodies: BTreeMap<String, String>,
    /// Optional template description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

impl CopyTemplate {
    /// Validates all fields of this [`CopyTemplate`] exhaustively.
    pub fn validate(&self) -> Result<(), PluginError> {
        let Self {
            id,
            name,
            platform_id,
            kind,
            default_path,
            default_body,
            localized_bodies,
            description,
        } = self;

        match kind {
            CopyTemplateKind::Hook
            | CopyTemplateKind::Caption
            | CopyTemplateKind::Carousel
            | CopyTemplateKind::Post
            | CopyTemplateKind::Script => {}
        }

        validate_plugin_identifier(id, "copy_template.id")?;
        validate_label(name, "copy_template.name")?;
        validate_plugin_identifier(platform_id, "copy_template.platform_id")?;

        let normalized = validate_copy_doc_path(default_path)?;
        if normalized != *default_path {
            return Err(PluginError::InvalidField {
                field: "copy_template.default_path",
                reason: "default_path must be a normalized docs/.../*.md path",
            });
        }

        validate_template_body(default_body, "copy_template.default_body")?;

        if localized_bodies.len() > MAX_COPY_TEMPLATE_LOCALES {
            return Err(PluginError::InvalidField {
                field: "copy_template.localized_bodies",
                reason: "localized_bodies exceeds maximum allowed locale overrides (32)",
            });
        }
        let mut seen_lower_tags = BTreeSet::new();
        for (lang_tag, body) in localized_bodies {
            validate_bcp47_language_tag(lang_tag).map_err(|_| PluginError::InvalidField {
                field: "copy_template.localized_bodies",
                reason: "localized_bodies keys must be valid BCP-47 language tags",
            })?;
            if !seen_lower_tags.insert(lang_tag.to_ascii_lowercase()) {
                return Err(PluginError::InvalidField {
                    field: "copy_template.localized_bodies",
                    reason: "duplicate BCP-47 locale key (case-insensitive) in localized_bodies",
                });
            }
            validate_template_body(body, "copy_template.localized_bodies")?;
        }

        if let Some(desc) = description {
            validate_optional_notes(desc, "copy_template.description")?;
        }
        Ok(())
    }

    /// Resolves the best matching Markdown body for an optional BCP-47 `language` tag:
    /// exact tag match (case-insensitive) -> primary language subtag match -> `default_body`.
    pub fn resolve_body(&self, language: Option<&str>) -> &str {
        let Some(requested) = language.map(str::trim).filter(|s| !s.is_empty()) else {
            return &self.default_body;
        };

        // 1. Exact case-insensitive BCP-47 match (e.g. `"es-419"` == `"es-419"`).
        if let Some((_, body)) = self
            .localized_bodies
            .iter()
            .find(|(tag, _)| tag.eq_ignore_ascii_case(requested))
        {
            return body;
        }

        // 2. Primary language subtag fallback (e.g. `"es-419"` -> `"es"`).
        if let Some(primary) = requested.split('-').next()
            && !primary.eq_ignore_ascii_case(requested)
            && let Some((_, body)) = self
                .localized_bodies
                .iter()
                .find(|(tag, _)| tag.eq_ignore_ascii_case(primary))
        {
            return body;
        }

        &self.default_body
    }

    /// Emits typed `zonda-proto::Command`s (`CreateCopyDoc` or `UpdateCopyDoc`) instantiating
    /// this template onto a Deliverable without mutating `project` directly (ADR-0001).
    pub fn instantiate_commands(
        &self,
        project: &Project,
        options: &CopyTemplateInstantiateOptions,
    ) -> Result<Vec<Command>, PluginError> {
        self.validate()?;
        options.validate()?;

        let resolved_language = options.language.as_deref();
        let body = self.resolve_body(resolved_language).to_string();
        validate_copy_doc_content(&body)?;

        let deliverable = project.deliverables.get(&options.deliverable_id);
        let explicit_normalized_path = match options.path.as_deref() {
            Some(raw) => Some(validate_copy_doc_path(raw)?),
            None => None,
        };
        let default_normalized_path = validate_copy_doc_path(&self.default_path)?;

        // Determine whether this instantiation targets an existing attached Copy Doc on the Deliverable.
        let existing_doc = deliverable.and_then(|deliv| {
            if let Some(explicit_id) = options.copy_doc_id.as_deref() {
                deliv.copy_docs.iter().find(|doc| doc.id == explicit_id)
            } else {
                let target_path = explicit_normalized_path
                    .as_deref()
                    .unwrap_or(&default_normalized_path);
                deliv
                    .copy_docs
                    .iter()
                    .find(|doc| doc.id == self.id || doc.path == target_path)
            }
        });

        let cmd = match existing_doc {
            Some(existing) => {
                if !options.overwrite_existing {
                    return Err(PluginError::InvalidField {
                        field: "copy_doc_id",
                        reason: "copy doc already exists on deliverable and overwrite_existing is false",
                    });
                }
                Command::UpdateCopyDoc {
                    deliverable_id: options.deliverable_id.clone(),
                    copy_doc_id: existing.id.clone(),
                    content: body,
                }
            }
            None => {
                let final_path = match explicit_normalized_path {
                    Some(explicit) => explicit,
                    None => derive_unique_default_copy_doc_path(
                        &default_normalized_path,
                        &options.deliverable_id,
                        project,
                        &options.occupied_paths,
                    )?,
                };
                let copy_doc_id = options
                    .copy_doc_id
                    .clone()
                    .unwrap_or_else(|| self.id.clone());
                let title = options
                    .title
                    .clone()
                    .unwrap_or_else(|| self.name.clone());
                let copy_doc = CopyDoc {
                    id: copy_doc_id,
                    title,
                    path: final_path,
                    language: options.language.clone(),
                };
                copy_doc.validate()?;
                Command::CreateCopyDoc {
                    deliverable_id: options.deliverable_id.clone(),
                    copy_doc,
                    content: body,
                }
            }
        };

        cmd.validate()?;
        Ok(vec![cmd])
    }

    /// Builds a validated atomic `zonda-proto::Transaction` instantiating this template onto `project`.
    pub fn build_instantiate_transaction(
        &self,
        project: &Project,
        options: &CopyTemplateInstantiateOptions,
    ) -> Result<Transaction, PluginError> {
        let commands = self.instantiate_commands(project, options)?;
        let label = format!("Instantiate Social Copy Template {}", self.id);
        let tx = Transaction::new(label, commands)?;
        Ok(tx)
    }
}

/// Options controlling how a [`CopyTemplate`] is instantiated into `CreateCopyDoc` / `UpdateCopyDoc`
/// `zonda-proto::Command`s.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyTemplateInstantiateOptions {
    pub deliverable_id: String,
    pub copy_doc_id: Option<String>,
    pub title: Option<String>,
    pub path: Option<String>,
    pub language: Option<String>,
    pub overwrite_existing: bool,
    /// Optional set of project-relative `docs/.../*.md` paths already present in the engine's
    /// Copy Docs map (including unattached docs), used alongside `project.deliverables` to derive
    /// a collision-free default path when `path` is omitted.
    pub occupied_paths: BTreeSet<String>,
}

impl CopyTemplateInstantiateOptions {
    /// Creates default instantiation options targeting `deliverable_id` with `overwrite_existing = true`.
    pub fn for_deliverable(deliverable_id: impl Into<String>) -> Self {
        Self {
            deliverable_id: deliverable_id.into(),
            copy_doc_id: None,
            title: None,
            path: None,
            language: None,
            overwrite_existing: true,
            occupied_paths: BTreeSet::new(),
        }
    }

    /// Validates all option fields exhaustively.
    pub fn validate(&self) -> Result<(), PluginError> {
        let Self {
            deliverable_id,
            copy_doc_id,
            title,
            path,
            language,
            overwrite_existing,
            occupied_paths,
        } = self;

        let _ = (overwrite_existing, occupied_paths);

        validate_identifier(deliverable_id, "instantiate.deliverable_id")?;
        if let Some(id) = copy_doc_id {
            validate_identifier(id, "instantiate.copy_doc_id")?;
        }
        if let Some(t) = title {
            validate_label(t, "instantiate.title")?;
        }
        if let Some(p) = path {
            let _ = validate_copy_doc_path(p)?;
        }
        if let Some(lang) = language {
            validate_bcp47_language_tag(lang).map_err(|_| PluginError::InvalidField {
                field: "instantiate.language",
                reason: "invalid BCP-47 language tag",
            })?;
        }
        Ok(())
    }
}

/// Declarative Social Copy Helpers manifest loaded by `zonda-plugin` from built-in, global,
/// or project-local packs (`social-copy.json` or standalone `*.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SocialCopyManifest {
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub copy_guides: Vec<PlatformCopyGuide>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub copy_templates: Vec<CopyTemplate>,
}

impl SocialCopyManifest {
    /// Validates all fields, bounds, unique IDs, BCP-47 locale keys, and safe `docs/*.md` paths.
    pub fn validate(&self) -> Result<(), PluginError> {
        let Self {
            schema_version,
            id,
            name,
            version,
            description,
            copy_guides,
            copy_templates,
        } = self;

        if *schema_version != PLUGIN_MANIFEST_SCHEMA_VERSION {
            return Err(PluginError::UnsupportedSchemaVersion {
                found: *schema_version,
                expected: PLUGIN_MANIFEST_SCHEMA_VERSION,
            });
        }
        validate_plugin_identifier(id, "social_copy.id")?;
        validate_label(name, "social_copy.name")?;
        validate_label(version, "social_copy.version")?;
        if let Some(desc) = description {
            validate_optional_notes(desc, "social_copy.description")?;
        }

        if copy_guides.is_empty() && copy_templates.is_empty() {
            return Err(PluginError::InvalidField {
                field: "social_copy",
                reason: "manifest must define at least one copy_guide or copy_template",
            });
        }
        if copy_guides.len() > MAX_COPY_GUIDES_PER_MANIFEST {
            return Err(PluginError::InvalidField {
                field: "social_copy.copy_guides",
                reason: "manifest exceeds maximum allowed copy guides (64)",
            });
        }
        if copy_templates.len() > MAX_COPY_TEMPLATES_PER_MANIFEST {
            return Err(PluginError::InvalidField {
                field: "social_copy.copy_templates",
                reason: "manifest exceeds maximum allowed copy templates (64)",
            });
        }

        let mut seen_guides = BTreeSet::new();
        for guide in copy_guides {
            guide.validate()?;
            if !seen_guides.insert(guide.platform_id.as_str()) {
                return Err(PluginError::InvalidField {
                    field: "social_copy.copy_guides",
                    reason: "duplicate platform_id within social copy manifest",
                });
            }
        }

        let mut seen_templates = BTreeSet::new();
        for template in copy_templates {
            template.validate()?;
            if !seen_templates.insert(template.id.as_str()) {
                return Err(PluginError::InvalidField {
                    field: "social_copy.copy_templates",
                    reason: "duplicate copy template id within social copy manifest",
                });
            }
        }

        Ok(())
    }

    /// Parses and validates an untrusted Social Copy manifest byte slice using [`PluginParseLimits::default`].
    pub fn from_json_bytes(bytes: &[u8]) -> Result<Self, PluginError> {
        Self::from_json_bytes_with_limits(bytes, PluginParseLimits::default())
    }

    /// Parses and validates an untrusted Social Copy manifest byte slice with explicit pre-decode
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

    /// Parses and validates an untrusted UTF-8 Social Copy manifest JSON string.
    pub fn from_json_str(input: &str) -> Result<Self, PluginError> {
        Self::from_json_bytes(input.as_bytes())
    }
}

/// Overall character-limit compliance status returned by [`PlatformCopyGuide::evaluate`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CopyLimitStatus {
    Ok,
    Warning,
    Overflow,
}

/// Machine-readable lint diagnostic code emitted when evaluating a Copy Doc against a guide.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CopyLintCode {
    CharacterLimitWarning,
    CharacterLimitOverflow,
    HookExceedsFoldLimit,
    HashtagCountExceeded,
    MissingCta,
}

/// Severity level for a [`CopyLintDiagnostic`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CopyLintSeverity {
    Info,
    Warning,
    Error,
}

/// Structured lint check finding produced while evaluating a Copy Doc against a [`PlatformCopyGuide`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CopyLintDiagnostic {
    pub code: CopyLintCode,
    pub severity: CopyLintSeverity,
    pub message: String,
}

/// Exact UTF-8/grapheme character-limit and copy-lint evaluation result for a Markdown Copy Doc.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CopyGuideEvaluation {
    pub platform_id: String,
    pub guide_name: String,
    pub plugin_id: String,
    pub source: PluginSource,
    /// Exact Unicode extended grapheme cluster count (UAX #29).
    pub grapheme_count: usize,
    /// Exact UTF-8 byte length of the evaluated Copy Doc text.
    pub utf8_byte_count: usize,
    /// Target maximum grapheme limit for the platform.
    pub limit: usize,
    /// Soft warning threshold in graphemes.
    pub warn_at: usize,
    /// Graphemes remaining before hitting `limit` (`0` when at or above `limit`).
    pub remaining_count: usize,
    /// Graphemes exceeding `limit` (`0` when at or below `limit`).
    pub overflow_count: usize,
    /// Limit compliance status (`ok`, `warning`, or `overflow`).
    pub status: CopyLimitStatus,
    /// Grapheme count of the opening hook / lead line.
    pub hook_grapheme_count: usize,
    /// Configured opening hook / fold preview limit, if declared by the guide.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hook_limit: Option<usize>,
    /// Count of `#hashtag` tokens found in the Copy Doc (excluding Markdown `# Heading` syntax).
    pub hashtag_count: usize,
    /// Configured maximum recommended hashtag count, if declared by the guide.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_hashtags: Option<usize>,
    /// Whether a Call-To-Action (CTA) section or prompt cue was detected.
    pub has_cta: bool,
    /// Actionable lint diagnostics (character limit, hook fold, hashtag count, CTA).
    pub diagnostics: Vec<CopyLintDiagnostic>,
}

/// Counts Unicode extended grapheme clusters (UAX #29) accurately across arbitrary scripts,
/// combining marks (`e` + U+0301), Spanish accents (`áéíóúñ¿¡`), and ZWJ/flag emojis.
pub fn count_graphemes(text: &str) -> usize {
    UnicodeSegmentation::graphemes(text, true).count()
}

/// Counts social `#hashtag` tokens in Markdown copy while ignoring Markdown `# Heading` lines
/// and URL `#fragment` anchors.
pub fn count_hashtags(content: &str) -> usize {
    let mut count = 0usize;
    let mut prev: Option<char> = None;
    let mut chars = content.chars().peekable();

    while let Some(ch) = chars.next() {
        if ch == '#' {
            let valid_before = match prev {
                None => true,
                Some(p) => {
                    p.is_whitespace()
                        || matches!(p, '(' | '[' | '{' | '"' | '\'' | '¡' | '¿' | ',' | ';')
                }
            };
            let valid_after = chars
                .peek()
                .is_some_and(|next| next.is_alphanumeric() || *next == '_');
            if valid_before && valid_after {
                count = count.saturating_add(1);
            }
        }
        prev = Some(ch);
    }

    count
}

/// Measures the opening hook / lead line in Unicode extended grapheme clusters.
///
/// Skips blank lines, Markdown ATX heading lines (`# Title`), and horizontal rules (`---`)
/// to locate the first body line. Falls back to the first heading's text if the Copy Doc
/// contains only headings.
pub fn measure_hook_graphemes(content: &str) -> usize {
    let mut first_heading_text: Option<&str> = None;

    for raw_line in content.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || is_horizontal_rule(trimmed) {
            continue;
        }
        if let Some(heading_text) = strip_markdown_heading(trimmed) {
            if first_heading_text.is_none() && !heading_text.is_empty() {
                first_heading_text = Some(heading_text);
            }
            continue;
        }
        return count_graphemes(trimmed);
    }

    first_heading_text.map_or(0, count_graphemes)
}

/// Detects whether a Copy Doc contains a Call-To-Action (CTA) heading, link, or prompt cue
/// across English and Spanish copy conventions.
pub fn detect_cta(content: &str) -> bool {
    for raw_line in content.lines() {
        let trimmed = raw_line.trim();
        if let Some(heading_text) = strip_markdown_heading(trimmed) {
            let lower_heading = heading_text.to_lowercase();
            if lower_heading == "cta"
                || lower_heading.contains("call to action")
                || lower_heading.contains("call-to-action")
                || lower_heading.contains("llamada a la acción")
                || lower_heading.contains("llamado a la acción")
                || lower_heading.contains("llamada a la accion")
                || lower_heading.contains("llamado a la accion")
            {
                return true;
            }
        }
    }

    let lower = content.to_lowercase();
    if lower.contains("](http://") || lower.contains("](https://") {
        return true;
    }

    const CTA_CUES: &[&str] = &[
        "cta:",
        "link in bio",
        "enlace en bio",
        "enlace en la bio",
        "link below",
        "enlace abajo",
        "comment ",
        "comenta",
        "save this",
        "guarda este",
        "guarda esta",
        "guárdalo",
        "guardalo",
        "share this",
        "comparte",
        "subscribe",
        "suscríbete",
        "suscribete",
        "follow ",
        "síguenos",
        "siguenos",
        "sígueme",
        "sigueme",
        "download",
        "descarga",
        "sign up",
        "regístrate",
        "registrate",
        "learn more",
        "más información",
        "mas informacion",
        "cuéntanos",
        "cuentanos",
        "tell us",
        "let us know",
        "dm us",
        "escríbenos",
        "escribenos",
        "try it",
        "pruébalo",
        "pruebalo",
        "join us",
        "únete",
        "unete",
    ];

    CTA_CUES.iter().any(|cue| lower.contains(cue))
}

fn strip_markdown_heading(trimmed: &str) -> Option<&str> {
    if !trimmed.starts_with('#') {
        return None;
    }
    let after_hashes = trimmed.trim_start_matches('#');
    if after_hashes.is_empty() {
        return Some("");
    }
    if after_hashes.starts_with(char::is_whitespace) {
        return Some(after_hashes.trim());
    }
    None
}

fn is_horizontal_rule(trimmed: &str) -> bool {
    let compact: String = trimmed.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.len() < 3 {
        return false;
    }
    compact.chars().all(|c| c == '-')
        || compact.chars().all(|c| c == '*')
        || compact.chars().all(|c| c == '_')
}

fn validate_template_body(body: &str, field: &'static str) -> Result<(), PluginError> {
    if body.trim().is_empty() {
        return Err(PluginError::InvalidField {
            field,
            reason: "template body cannot be empty or whitespace",
        });
    }
    if body.len() > MAX_COPY_TEMPLATE_BODY_BYTES {
        return Err(PluginError::InvalidField {
            field,
            reason: "template body exceeds maximum allowed size (64 KiB)",
        });
    }
    validate_copy_doc_content(body)?;
    Ok(())
}

fn validate_optional_notes(notes: &str, field: &'static str) -> Result<(), PluginError> {
    if notes.len() > MAX_COPY_HELPER_NOTES_BYTES {
        return Err(PluginError::InvalidField {
            field,
            reason: "notes/description exceeds maximum allowed length (2 KiB)",
        });
    }
    if notes.contains('\0') {
        return Err(PluginError::InvalidField {
            field,
            reason: "notes/description cannot contain NUL bytes",
        });
    }
    Ok(())
}

/// Derives a collision-free default Copy Doc path under `docs/` when `options.path` is omitted.
///
/// Prefers `default_path` verbatim when unused; if another Deliverable or existing Copy Doc
/// already occupies `default_path`, derives `docs/<deliverable_id>/<tail>` first and then a
/// bounded numeric suffix (`-2`, `-3`, ...) so reusing a template across multiple Deliverables
/// succeeds without colliding on `copy_doc_path`.
fn derive_unique_default_copy_doc_path(
    default_path: &str,
    deliverable_id: &str,
    project: &Project,
    extra_occupied: &BTreeSet<String>,
) -> Result<String, PluginError> {
    let mut occupied: BTreeSet<&str> = BTreeSet::new();
    for deliv in project.deliverables.values() {
        for doc in &deliv.copy_docs {
            occupied.insert(doc.path.as_str());
        }
    }
    for path in extra_occupied {
        occupied.insert(path.as_str());
    }

    if !occupied.contains(default_path) {
        return Ok(default_path.to_string());
    }

    let tail = default_path
        .strip_prefix("docs/")
        .unwrap_or(default_path);
    let tail_stem = tail.strip_suffix(".md").unwrap_or(tail);
    let safe_deliv = sanitize_deliverable_segment(deliverable_id);

    // 1. Prefer `docs/<deliverable_id>/<tail>` when valid and unoccupied.
    let scoped_candidate = format!("docs/{safe_deliv}/{tail}");
    if let Ok(valid) = validate_copy_doc_path(&scoped_candidate)
        && !occupied.contains(valid.as_str())
    {
        return Ok(valid);
    }

    // 2. Fall back to bounded numeric suffixes (`docs/<deliverable_id>/<stem>-<n>.md`,
    //    or `docs/<stem>-<n>.md` if scoping exceeded max directory depth/length).
    let max_attempts = MAX_COPY_DOCS_PER_PROJECT.saturating_add(2);
    for suffix in 2..=max_attempts {
        let scoped_numbered = format!("docs/{safe_deliv}/{tail_stem}-{suffix}.md");
        if let Ok(valid) = validate_copy_doc_path(&scoped_numbered)
            && !occupied.contains(valid.as_str())
        {
            return Ok(valid);
        }
        let flat_numbered = format!("docs/{tail_stem}-{suffix}.md");
        if let Ok(valid) = validate_copy_doc_path(&flat_numbered)
            && !occupied.contains(valid.as_str())
        {
            return Ok(valid);
        }
    }

    Err(PluginError::InvalidField {
        field: "copy_doc.path",
        reason: "unable to derive a unique default Copy Doc path within project limits",
    })
}

fn sanitize_deliverable_segment(deliverable_id: &str) -> String {
    let sanitized: String = deliverable_id
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = sanitized.trim_matches('-');
    if trimmed.is_empty() {
        "deliverable".to_string()
    } else {
        trimmed.to_string()
    }
}
