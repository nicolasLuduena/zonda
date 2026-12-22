use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use zonda_doc::{
    DocError, MAX_WGSL_SHADER_BYTES, PROJECT_FILE_NAME, ParseLimits, Project,
    load_project_dir_with_limits, read_bounded_file, validate_json_depth, validate_no_traversal,
    verify_existing_child_within_root,
};
use zonda_proto::{Command, Transaction};

use crate::brand_kit::{
    BRAND_KIT_MANIFEST_FILE_NAME, BrandKitManifest, check_optional_logo_within_root,
};
use crate::builtin::{
    BUILTIN_BRAND_KITS_PLUGIN_ID, BUILTIN_VIDEO_GEN_STARTER_PLUGIN_ID, BUILTIN_WHISPER_PLUGIN_ID,
    builtin_brand_kit_manifests, builtin_caption_styles_manifest,
    builtin_platform_presets_manifest, builtin_shader_pack_manifest, builtin_social_copy_manifest,
    builtin_starter_skills, builtin_video_gen_starter_manifest,
    builtin_whisper_media_tool_manifest,
};
use crate::caption_style::{
    ApplyCaptionStyleOptions, CAPTION_STYLE_MANIFEST_FILE_NAME, CaptionStylePackManifest,
    CaptionStylePreset,
};
use crate::error::PluginError;
use crate::manifest::{PlatformPreset, PluginManifest, PluginParseLimits};
use crate::media_tool::{MEDIA_TOOL_MANIFEST_FILE_NAME, MediaToolKind, MediaToolManifest};
use crate::media_tool_general::HttpEndpointPolicy;
use crate::shader_pack::{
    ApplyClipTransitionOptions, ApplyShaderFilterOptions, SHADER_PACK_MANIFEST_FILE_NAME,
    ShaderPackEntry, ShaderPackManifest, build_apply_clip_transition_commands,
    build_apply_shader_filter_commands, build_shader_effects_transaction,
};
use crate::skill::{
    GlobalSkillsState, MarkdownSkill, ProjectSkillsExt, ResolvedSkill, SKILLS_DIR_NAME,
    SKILLS_STATE_FILE_NAME, SkillSource, read_project_skills_ext,
};
use crate::social_copy::{
    CopyGuideEvaluation, CopyTemplate, CopyTemplateInstantiateOptions, PlatformCopyGuide,
    SOCIAL_COPY_MANIFEST_FILE_NAME, SocialCopyManifest,
};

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

/// Machine-readable classification for non-fatal untrusted plugin manifest or skill warnings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginWarningCode {
    ManifestTooLarge,
    NestingTooDeep,
    MalformedManifest,
    InvalidManifest,
    SkillTooLarge,
    MalformedSkill,
    InvalidSkill,
    ShaderTooLarge,
    InvalidShader,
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

/// Resolved declarative Social Copy platform guide paired with its owning plugin ID and tier.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResolvedCopyGuide {
    pub guide: PlatformCopyGuide,
    pub plugin_id: String,
    pub source: PluginSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest_path: Option<String>,
}

/// Resolved declarative Social Copy starter template paired with its owning plugin ID and tier.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResolvedCopyTemplate {
    pub template: CopyTemplate,
    pub plugin_id: String,
    pub source: PluginSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest_path: Option<String>,
}

/// Resolved declarative Animated Caption Style preset paired with its owning plugin ID and tier.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResolvedCaptionStyle {
    pub preset: CaptionStylePreset,
    pub plugin_id: String,
    pub source: PluginSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest_path: Option<String>,
}

/// Resolved declarative WGSL runtime shader effect (filter or transition) paired with its owning
/// plugin ID, winning discovery tier, validated WGSL source, and lowercase SHA-256 hex digest.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResolvedShaderEffect {
    pub shader: ShaderPackEntry,
    pub plugin_id: String,
    pub source: PluginSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest_path: Option<String>,
    pub wgsl_source: String,
    pub sha256: String,
}

/// Declarative Plugin registry holding merged Built-in -> Global -> Project-local packs, skills, and warnings.
#[derive(Debug, Clone, PartialEq)]
pub struct PluginRegistry {
    plugins: BTreeMap<String, LoadedPlugin>,
    platform_presets: BTreeMap<String, ResolvedPlatformPreset>,
    brand_kits: BTreeMap<String, ResolvedBrandKit>,
    media_tools: BTreeMap<String, ResolvedMediaTool>,
    skills: BTreeMap<String, ResolvedSkill>,
    copy_guides: BTreeMap<String, ResolvedCopyGuide>,
    copy_templates: BTreeMap<String, ResolvedCopyTemplate>,
    caption_styles: BTreeMap<String, ResolvedCaptionStyle>,
    shader_effects: BTreeMap<String, ResolvedShaderEffect>,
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

    /// Discovers declarative plugins with explicit pre-decode resource [`PluginParseLimits`] and
    /// strict default [`HttpEndpointPolicy::strict`].
    ///
    /// Explicit path traversal (`..`) in `global_config_dir` or `project_dir` returns `Err`.
    /// Untrusted or malformed plugin files inside discovered `plugins/` directories emit structured
    /// [`PluginWarning`] entries and are skipped without panicking or failing discovery.
    pub fn discover_with_limits(
        global_config_dir: Option<&Path>,
        project_dir: Option<&Path>,
        limits: PluginParseLimits,
    ) -> Result<Self, PluginError> {
        Self::discover_with_policy(
            global_config_dir,
            project_dir,
            limits,
            HttpEndpointPolicy::strict(),
        )
    }

    /// Discovers declarative plugins with explicit pre-decode resource [`PluginParseLimits`] and
    /// host [`HttpEndpointPolicy`].
    pub fn discover_with_policy(
        global_config_dir: Option<&Path>,
        project_dir: Option<&Path>,
        limits: PluginParseLimits,
        http_policy: HttpEndpointPolicy,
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
            skills: BTreeMap::new(),
            copy_guides: BTreeMap::new(),
            copy_templates: BTreeMap::new(),
            caption_styles: BTreeMap::new(),
            shader_effects: BTreeMap::new(),
            warnings: Vec::new(),
        };

        // 1. Built-in packs and starter skills (lowest precedence).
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

        let builtin_video_gen = builtin_video_gen_starter_manifest();
        builtin_video_gen.validate()?;
        registry.register_media_tool(
            builtin_video_gen,
            BUILTIN_VIDEO_GEN_STARTER_PLUGIN_ID.to_string(),
            PluginSource::BuiltIn,
        );

        for skill in builtin_starter_skills()? {
            registry.register_skill(skill, SkillSource::Builtin, None);
        }

        let builtin_social_copy = builtin_social_copy_manifest();
        builtin_social_copy.validate()?;
        registry.register_social_copy_manifest(builtin_social_copy, PluginSource::BuiltIn, None);

        let builtin_caption_styles = builtin_caption_styles_manifest();
        builtin_caption_styles.validate()?;
        registry.register_caption_style_pack(builtin_caption_styles, PluginSource::BuiltIn, None);

        let builtin_shaders = builtin_shader_pack_manifest();
        builtin_shaders.validate()?;
        registry.register_shader_pack(builtin_shaders, None, PluginSource::BuiltIn, None);

        // 2. Global user plugins (`~/.config/zonda/plugins/`), optional top-level
        //    `~/.config/zonda/caption-styles.json`, and skills (`~/.config/zonda/skills/`).
        if let Some(cfg_dir) = global_config_dir {
            registry.scan_global_caption_styles_file(cfg_dir, limits);
            registry.scan_parent_plugins_dir(cfg_dir, PluginSource::Global, limits, http_policy);
            registry.scan_global_skills_dir(cfg_dir, limits);
        }

        // 3. Project-local plugins (`<project>/plugins/`) and skills (`<project>/plugins/skills/`, highest precedence).
        if let Some(proj_dir) = project_dir {
            registry.scan_parent_plugins_dir(
                proj_dir,
                PluginSource::ProjectLocal,
                limits,
                http_policy,
            );
            registry.scan_project_skills_dir(proj_dir, limits);
        }

        // Rebuild resolved presets from the settled winning plugins in ascending tier order so
        // replacing a plugin never deletes a lower-tier preset it had been shadowing.
        registry.rebuild_platform_presets();

        // 4. Apply persisted per-user (`skills-state.json`) and optional per-project (`ext["zonda.skills"]`) disable flags.
        let global_state = match global_config_dir {
            Some(cfg_dir) => registry.load_global_skills_state_nonfatal(cfg_dir, limits),
            None => GlobalSkillsState::empty(),
        };
        let project_ext = match project_dir {
            Some(proj_dir) => registry.load_project_skills_ext_nonfatal(proj_dir),
            None => None,
        };
        registry.apply_disable_state(&global_state, project_ext.as_ref());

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

    /// Returns all active Media Tools sorted deterministically by tool ID.
    pub fn media_tools(&self) -> Vec<&ResolvedMediaTool> {
        self.media_tools.values().collect()
    }

    /// Returns all active Media Tools matching `kind` sorted deterministically by tool ID.
    pub fn media_tools_by_kind(&self, kind: MediaToolKind) -> Vec<&ResolvedMediaTool> {
        self.media_tools
            .values()
            .filter(|resolved| resolved.tool.kind == kind)
            .collect()
    }

    /// The Media Tool of `kind` to use when the user names none: a project-local tool wins over a
    /// global one and that over a built-in one, then the smallest tool ID wins.
    pub fn preferred_media_tool(&self, kind: MediaToolKind) -> Option<&ResolvedMediaTool> {
        self.media_tools
            .values()
            .filter(|resolved| resolved.tool.kind == kind)
            .min_by_key(|resolved| (Reverse(resolved.source), resolved.tool.id.as_str()))
    }

    /// Looks up an active Media Tool by ID.
    pub fn media_tool(&self, id: &str) -> Option<&ResolvedMediaTool> {
        self.media_tools.get(id)
    }

    /// Returns all discovered Markdown Skills (enabled and disabled) sorted deterministically by ID.
    pub fn skills(&self) -> Vec<&ResolvedSkill> {
        self.skills.values().collect()
    }

    /// Returns only active (non-disabled) Markdown Skills sorted deterministically by ID.
    pub fn active_skills(&self) -> Vec<&ResolvedSkill> {
        self.skills
            .values()
            .filter(|skill| skill.enabled)
            .collect()
    }

    /// Looks up a discovered Markdown Skill by ID regardless of enabled/disabled status.
    pub fn skill(&self, id: &str) -> Option<&ResolvedSkill> {
        self.skills.get(id)
    }

    /// Looks up an active (enabled) Markdown Skill by ID; returns `None` when disabled or absent.
    pub fn active_skill(&self, id: &str) -> Option<&ResolvedSkill> {
        self.skills.get(id).filter(|skill| skill.enabled)
    }

    /// Recomputes effective `enabled` status across all discovered skills from persisted global and
    /// optional per-project state without rescanning `.md` files on disk.
    pub fn apply_disable_state(
        &mut self,
        global: &GlobalSkillsState,
        project: Option<&ProjectSkillsExt>,
    ) {
        for (id, resolved) in &mut self.skills {
            let disabled_by_global = global.is_disabled(id);
            let disabled_by_project = project.and_then(|ext| ext.disabled_override(id));
            resolved.disabled_by_global = disabled_by_global;
            resolved.disabled_by_project = disabled_by_project;
            resolved.enabled = match disabled_by_project {
                Some(true) => false,
                Some(false) => true,
                None => !disabled_by_global,
            };
        }
    }

    /// Updates global disable flags in-place while preserving each skill's existing per-project override.
    pub fn apply_global_disable_state(&mut self, global: &GlobalSkillsState) {
        for (id, resolved) in &mut self.skills {
            let disabled_by_global = global.is_disabled(id);
            resolved.disabled_by_global = disabled_by_global;
            resolved.enabled = match resolved.disabled_by_project {
                Some(true) => false,
                Some(false) => true,
                None => !disabled_by_global,
            };
        }
    }

    /// Updates per-project disable overrides in-place while preserving each skill's existing global flag.
    pub fn apply_project_disable_state(&mut self, project: Option<&ProjectSkillsExt>) {
        for (id, resolved) in &mut self.skills {
            let disabled_by_project = project.and_then(|ext| ext.disabled_override(id));
            resolved.disabled_by_project = disabled_by_project;
            resolved.enabled = match disabled_by_project {
                Some(true) => false,
                Some(false) => true,
                None => !resolved.disabled_by_global,
            };
        }
    }

    /// Returns all active Social Copy platform guides sorted deterministically by platform ID.
    pub fn copy_guides(&self) -> Vec<&ResolvedCopyGuide> {
        self.copy_guides.values().collect()
    }

    /// Looks up an active Social Copy platform guide by platform ID.
    pub fn copy_guide(&self, platform_id: &str) -> Option<&ResolvedCopyGuide> {
        self.copy_guides.get(platform_id)
    }

    /// Returns all active Social Copy starter templates sorted deterministically by template ID.
    pub fn copy_templates(&self) -> Vec<&ResolvedCopyTemplate> {
        self.copy_templates.values().collect()
    }

    /// Looks up an active Social Copy starter template by template ID.
    pub fn copy_template(&self, template_id: &str) -> Option<&ResolvedCopyTemplate> {
        self.copy_templates.get(template_id)
    }

    /// Evaluates UTF-8/grapheme character limits and copy-lint rules for `content` against
    /// the resolved platform guide `platform_id`.
    pub fn evaluate_copy_guide(
        &self,
        platform_id: &str,
        content: &str,
    ) -> Result<CopyGuideEvaluation, PluginError> {
        let resolved =
            self.copy_guides
                .get(platform_id)
                .ok_or_else(|| PluginError::CopyGuideNotFound {
                    platform_id: platform_id.to_string(),
                })?;
        resolved
            .guide
            .evaluate(&resolved.plugin_id, resolved.source, content)
    }

    /// Evaluates `content` against all active Social Copy platform guides in deterministic ID order.
    pub fn evaluate_all_copy_guides(
        &self,
        content: &str,
    ) -> Result<Vec<CopyGuideEvaluation>, PluginError> {
        let mut results = Vec::with_capacity(self.copy_guides.len());
        for resolved in self.copy_guides.values() {
            results.push(resolved.guide.evaluate(
                &resolved.plugin_id,
                resolved.source,
                content,
            )?);
        }
        Ok(results)
    }

    /// Emits typed `zonda-proto` Commands (`CreateCopyDoc` / `UpdateCopyDoc`) instantiating
    /// `template_id` onto a Deliverable without mutating `project` directly (ADR-0001).
    pub fn instantiate_copy_template_commands(
        &self,
        template_id: &str,
        project: &Project,
        options: &CopyTemplateInstantiateOptions,
    ) -> Result<Vec<Command>, PluginError> {
        let resolved =
            self.copy_templates
                .get(template_id)
                .ok_or_else(|| PluginError::CopyTemplateNotFound {
                    template_id: template_id.to_string(),
                })?;
        resolved.template.instantiate_commands(project, options)
    }

    /// Builds a validated atomic `zonda-proto` [`Transaction`] instantiating `template_id` onto `project`.
    pub fn build_instantiate_copy_template_transaction(
        &self,
        template_id: &str,
        project: &Project,
        options: &CopyTemplateInstantiateOptions,
    ) -> Result<Transaction, PluginError> {
        let resolved =
            self.copy_templates
                .get(template_id)
                .ok_or_else(|| PluginError::CopyTemplateNotFound {
                    template_id: template_id.to_string(),
                })?;
        resolved
            .template
            .build_instantiate_transaction(project, options)
    }

    /// Returns all active Animated Caption Style presets sorted deterministically by preset ID.
    pub fn caption_styles(&self) -> Vec<&ResolvedCaptionStyle> {
        self.caption_styles.values().collect()
    }

    /// Looks up an active Animated Caption Style preset by preset ID (e.g. `"karaoke"`, `"word-highlight"`, `"pop"`).
    pub fn caption_style(&self, preset_id: &str) -> Option<&ResolvedCaptionStyle> {
        self.caption_styles.get(preset_id)
    }

    /// Emits typed `zonda-proto::Command`s applying caption style `preset_id` to a caption track or
    /// specific caption clips without mutating `project` directly (ADR-0001).
    pub fn apply_caption_style_commands(
        &self,
        preset_id: &str,
        project: &Project,
        options: &ApplyCaptionStyleOptions,
    ) -> Result<Vec<Command>, PluginError> {
        let resolved =
            self.caption_styles
                .get(preset_id)
                .ok_or_else(|| PluginError::CaptionStyleNotFound {
                    preset_id: preset_id.to_string(),
                })?;
        resolved
            .preset
            .apply_commands(&resolved.plugin_id, project, options)
    }

    /// Builds a validated atomic `zonda-proto::Transaction` applying caption style `preset_id` onto `project`.
    pub fn build_apply_caption_style_transaction(
        &self,
        preset_id: &str,
        project: &Project,
        options: &ApplyCaptionStyleOptions,
    ) -> Result<Transaction, PluginError> {
        let resolved =
            self.caption_styles
                .get(preset_id)
                .ok_or_else(|| PluginError::CaptionStyleNotFound {
                    preset_id: preset_id.to_string(),
                })?;
        resolved
            .preset
            .build_apply_transaction(&resolved.plugin_id, project, options)
    }

    /// Returns all resolved WGSL runtime shader effects (filters and transitions) in deterministic ID order.
    pub fn shader_effects(&self) -> Vec<&ResolvedShaderEffect> {
        self.shader_effects.values().collect()
    }

    /// Looks up a resolved WGSL runtime shader effect by ID.
    pub fn shader_effect(&self, shader_id: &str) -> Option<&ResolvedShaderEffect> {
        self.shader_effects.get(shader_id)
    }

    /// Emits typed `zonda-proto::Command`s applying a validated runtime `.wgsl` filter shader onto
    /// a static Page Layer or timed Track Clip without mutating `project` directly (ADR-0001).
    pub fn apply_shader_filter_commands(
        &self,
        shader_id: &str,
        project: &Project,
        options: &ApplyShaderFilterOptions,
    ) -> Result<Vec<Command>, PluginError> {
        let resolved =
            self.shader_effects
                .get(shader_id)
                .ok_or_else(|| PluginError::ShaderNotFound {
                    shader_id: shader_id.to_string(),
                })?;
        build_apply_shader_filter_commands(
            &resolved.shader,
            &resolved.wgsl_source,
            &resolved.sha256,
            project,
            options,
        )
    }

    /// Builds a validated atomic `zonda-proto::Transaction` applying a runtime `.wgsl` filter shader.
    pub fn build_apply_shader_filter_transaction(
        &self,
        shader_id: &str,
        project: &Project,
        options: &ApplyShaderFilterOptions,
    ) -> Result<Transaction, PluginError> {
        let commands = self.apply_shader_filter_commands(shader_id, project, options)?;
        build_shader_effects_transaction(format!("Apply WGSL Filter {shader_id}"), commands)
    }

    /// Emits typed `zonda-proto::Command`s applying a validated runtime `.wgsl` clip-to-clip
    /// transition shader without mutating `project` directly (ADR-0001).
    pub fn apply_clip_transition_commands(
        &self,
        shader_id: &str,
        project: &Project,
        options: &ApplyClipTransitionOptions,
    ) -> Result<Vec<Command>, PluginError> {
        let resolved =
            self.shader_effects
                .get(shader_id)
                .ok_or_else(|| PluginError::ShaderNotFound {
                    shader_id: shader_id.to_string(),
                })?;
        build_apply_clip_transition_commands(
            &resolved.shader,
            &resolved.wgsl_source,
            &resolved.sha256,
            project,
            options,
        )
    }

    /// Builds a validated atomic `zonda-proto::Transaction` applying a runtime `.wgsl` clip transition.
    pub fn build_apply_clip_transition_transaction(
        &self,
        shader_id: &str,
        project: &Project,
        options: &ApplyClipTransitionOptions,
    ) -> Result<Transaction, PluginError> {
        let commands = self.apply_clip_transition_commands(shader_id, project, options)?;
        build_shader_effects_transaction(format!("Apply WGSL Transition {shader_id}"), commands)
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

    fn register_skill(
        &mut self,
        skill: MarkdownSkill,
        source: SkillSource,
        path: Option<String>,
    ) {
        let should_insert = match self.skills.get(&skill.id) {
            Some(existing) => source >= existing.source,
            None => true,
        };
        if should_insert {
            self.skills.insert(
                skill.id.clone(),
                ResolvedSkill {
                    skill,
                    source,
                    enabled: true,
                    path,
                    disabled_by_global: false,
                    disabled_by_project: None,
                },
            );
        }
    }

    fn register_social_copy_manifest(
        &mut self,
        manifest: SocialCopyManifest,
        source: PluginSource,
        manifest_path: Option<String>,
    ) {
        let plugin_id = manifest.id;
        for guide in manifest.copy_guides {
            let should_insert = match self.copy_guides.get(&guide.platform_id) {
                Some(existing) => source >= existing.source,
                None => true,
            };
            if should_insert {
                self.copy_guides.insert(
                    guide.platform_id.clone(),
                    ResolvedCopyGuide {
                        guide,
                        plugin_id: plugin_id.clone(),
                        source,
                        manifest_path: manifest_path.clone(),
                    },
                );
            }
        }

        for template in manifest.copy_templates {
            let should_insert = match self.copy_templates.get(&template.id) {
                Some(existing) => source >= existing.source,
                None => true,
            };
            if should_insert {
                self.copy_templates.insert(
                    template.id.clone(),
                    ResolvedCopyTemplate {
                        template,
                        plugin_id: plugin_id.clone(),
                        source,
                        manifest_path: manifest_path.clone(),
                    },
                );
            }
        }
    }

    fn register_caption_style_pack(
        &mut self,
        manifest: CaptionStylePackManifest,
        source: PluginSource,
        manifest_path: Option<String>,
    ) {
        let plugin_id = manifest.id;
        for preset in manifest.caption_styles {
            let should_insert = match self.caption_styles.get(&preset.id) {
                Some(existing) => source >= existing.source,
                None => true,
            };
            if should_insert {
                self.caption_styles.insert(
                    preset.id.clone(),
                    ResolvedCaptionStyle {
                        preset,
                        plugin_id: plugin_id.clone(),
                        source,
                        manifest_path: manifest_path.clone(),
                    },
                );
            }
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

    fn scan_global_caption_styles_file(&mut self, cfg_dir: &Path, limits: PluginParseLimits) {
        let canonical_cfg = match fs::canonicalize(cfg_dir) {
            Ok(path) => path,
            Err(err) if err.kind() == ErrorKind::NotFound => return,
            Err(_) => return,
        };
        if !canonical_cfg.is_dir() {
            return;
        }
        match verify_existing_child_within_root(&canonical_cfg, CAPTION_STYLE_MANIFEST_FILE_NAME) {
            Ok(Some(path)) => {
                if path.is_file() {
                    self.load_caption_style_file(&path, PluginSource::Global, limits);
                } else {
                    self.warnings.push(PluginWarning {
                        source: PluginSource::Global,
                        path: path.to_string_lossy().into_owned(),
                        code: PluginWarningCode::InvalidManifest,
                        message: format!(
                            "{CAPTION_STYLE_MANIFEST_FILE_NAME} is not a regular file"
                        ),
                    });
                }
            }
            Ok(None) => {}
            Err(DocError::PathTraversal { path }) => {
                self.warnings.push(PluginWarning {
                    source: PluginSource::Global,
                    path: path.to_string_lossy().into_owned(),
                    code: PluginWarningCode::PathTraversal,
                    message: format!(
                        "{CAPTION_STYLE_MANIFEST_FILE_NAME} escapes config root via symlink"
                    ),
                });
            }
            Err(err) => {
                self.warnings.push(PluginWarning {
                    source: PluginSource::Global,
                    path: canonical_cfg
                        .join(CAPTION_STYLE_MANIFEST_FILE_NAME)
                        .to_string_lossy()
                        .into_owned(),
                    code: PluginWarningCode::IoError,
                    message: err.to_string(),
                });
            }
        }
    }

    fn scan_parent_plugins_dir(
        &mut self,
        parent_dir: &Path,
        source: PluginSource,
        limits: PluginParseLimits,
        http_policy: HttpEndpointPolicy,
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
                    self.load_manifest_file(
                        &canonical_entry,
                        project_root,
                        source,
                        limits,
                        http_policy,
                    );
                }
            } else if canonical_entry.is_dir() {
                if source == PluginSource::ProjectLocal && entry_name == SKILLS_DIR_NAME {
                    // Handled by `scan_project_skills_dir` (`<project>/plugins/skills/*.md`).
                    continue;
                }
                for manifest_file_name in [
                    PLUGIN_MANIFEST_FILE_NAME,
                    MEDIA_TOOL_MANIFEST_FILE_NAME,
                    BRAND_KIT_MANIFEST_FILE_NAME,
                    SOCIAL_COPY_MANIFEST_FILE_NAME,
                    CAPTION_STYLE_MANIFEST_FILE_NAME,
                    SHADER_PACK_MANIFEST_FILE_NAME,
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
                                    self.load_media_tool_file(
                                        &manifest_path,
                                        source,
                                        limits,
                                        http_policy,
                                    );
                                } else if manifest_file_name == BRAND_KIT_MANIFEST_FILE_NAME {
                                    self.load_brand_kit_file(
                                        &manifest_path,
                                        project_root,
                                        source,
                                        limits,
                                    );
                                } else if manifest_file_name == SOCIAL_COPY_MANIFEST_FILE_NAME {
                                    self.load_social_copy_file(&manifest_path, source, limits);
                                } else if manifest_file_name == CAPTION_STYLE_MANIFEST_FILE_NAME {
                                    self.load_caption_style_file(&manifest_path, source, limits);
                                } else if manifest_file_name == SHADER_PACK_MANIFEST_FILE_NAME {
                                    self.load_shader_pack_file(
                                        &manifest_path,
                                        &canonical_entry,
                                        source,
                                        limits,
                                    );
                                } else {
                                    self.load_manifest_file(
                                        &manifest_path,
                                        project_root,
                                        source,
                                        limits,
                                        http_policy,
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
        http_policy: HttpEndpointPolicy,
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
            match MediaToolManifest::from_json_bytes_with_policy(&bytes, limits, http_policy) {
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

        if looks_like_social_copy_manifest(&bytes, limits) {
            self.parse_and_register_social_copy(manifest_path, &bytes, source, limits);
            return;
        }

        if looks_like_caption_style_manifest(&bytes, limits) {
            self.parse_and_register_caption_styles(manifest_path, &bytes, source, limits);
            return;
        }

        if looks_like_shader_pack_manifest(&bytes, limits) {
            let pack_dir = manifest_path.parent().map(Path::to_path_buf);
            self.parse_and_register_shader_pack(
                manifest_path,
                pack_dir.as_deref(),
                &bytes,
                source,
                limits,
            );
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
        http_policy: HttpEndpointPolicy,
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

        match MediaToolManifest::from_json_bytes_with_policy(&bytes, limits, http_policy) {
            Ok(tool) => {
                let plugin_id = tool.id.clone();
                self.register_media_tool(tool, plugin_id, source);
            }
            Err(err) => {
                self.push_manifest_warning(manifest_path, source, err);
            }
        }
    }

    fn load_social_copy_file(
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
                        "social copy manifest exceeds size limit ({actual} bytes > {max} bytes)"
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

        self.parse_and_register_social_copy(manifest_path, &bytes, source, limits);
    }

    fn parse_and_register_social_copy(
        &mut self,
        manifest_path: &Path,
        bytes: &[u8],
        source: PluginSource,
        limits: PluginParseLimits,
    ) {
        match SocialCopyManifest::from_json_bytes_with_limits(bytes, limits) {
            Ok(manifest) => {
                self.register_social_copy_manifest(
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

    fn load_caption_style_file(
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
                        "caption style pack manifest exceeds size limit ({actual} bytes > {max} bytes)"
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

        self.parse_and_register_caption_styles(manifest_path, &bytes, source, limits);
    }

    fn parse_and_register_caption_styles(
        &mut self,
        manifest_path: &Path,
        bytes: &[u8],
        source: PluginSource,
        limits: PluginParseLimits,
    ) {
        match CaptionStylePackManifest::from_json_bytes_with_limits(bytes, limits) {
            Ok(manifest) => {
                self.register_caption_style_pack(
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

    fn load_shader_pack_file(
        &mut self,
        manifest_path: &Path,
        pack_dir_canonical: &Path,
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
                        "shader pack manifest exceeds size limit ({actual} bytes > {max} bytes)"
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

        self.parse_and_register_shader_pack(
            manifest_path,
            Some(pack_dir_canonical),
            &bytes,
            source,
            limits,
        );
    }

    fn parse_and_register_shader_pack(
        &mut self,
        manifest_path: &Path,
        pack_dir_canonical: Option<&Path>,
        bytes: &[u8],
        source: PluginSource,
        limits: PluginParseLimits,
    ) {
        match ShaderPackManifest::from_json_bytes_with_limits(bytes, limits) {
            Ok(manifest) => {
                self.register_shader_pack(
                    manifest,
                    pack_dir_canonical,
                    source,
                    Some(manifest_path.to_string_lossy().into_owned()),
                );
            }
            Err(err) => {
                self.push_manifest_warning(manifest_path, source, err);
            }
        }
    }

    fn register_shader_pack(
        &mut self,
        manifest: ShaderPackManifest,
        pack_dir_canonical: Option<&Path>,
        source: PluginSource,
        manifest_path: Option<String>,
    ) {
        let plugin_id = manifest.id;
        for entry in manifest.shaders {
            match entry.load_and_validate_wgsl(pack_dir_canonical, MAX_WGSL_SHADER_BYTES) {
                Ok((wgsl_source, sha256)) => {
                    let should_insert = match self.shader_effects.get(&entry.id) {
                        Some(existing) => source >= existing.source,
                        None => true,
                    };
                    if should_insert {
                        self.shader_effects.insert(
                            entry.id.clone(),
                            ResolvedShaderEffect {
                                shader: entry,
                                plugin_id: plugin_id.clone(),
                                source,
                                manifest_path: manifest_path.clone(),
                                wgsl_source,
                                sha256,
                            },
                        );
                    }
                }
                Err(err) => {
                    let warn_path = match (&entry.wgsl_file, pack_dir_canonical, &manifest_path) {
                        (Some(rel), Some(dir), _) => dir.join(rel).to_string_lossy().into_owned(),
                        (_, _, Some(mp)) => mp.clone(),
                        _ => format!("{plugin_id}/{}", entry.id),
                    };
                    self.push_manifest_warning(Path::new(&warn_path), source, err);
                }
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
            | PluginError::SkillNotFound { .. }
            | PluginError::CopyGuideNotFound { .. }
            | PluginError::CopyTemplateNotFound { .. }
            | PluginError::CaptionStyleNotFound { .. }
            | PluginError::ShaderNotFound { .. }
            | PluginError::MockBinaryNotFound
            | PluginError::Proto(_) => PluginWarningCode::InvalidManifest,
            PluginError::ShaderTooLarge { .. } => PluginWarningCode::ShaderTooLarge,
            PluginError::InvalidShader { .. } => PluginWarningCode::InvalidShader,
            PluginError::SkillTooLarge { .. } => PluginWarningCode::SkillTooLarge,
            PluginError::MalformedSkill { .. } => PluginWarningCode::MalformedSkill,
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

    fn scan_global_skills_dir(&mut self, cfg_dir: &Path, limits: PluginParseLimits) {
        let canonical_cfg = match fs::canonicalize(cfg_dir) {
            Ok(path) => path,
            Err(err) if err.kind() == ErrorKind::NotFound => return,
            Err(err) => {
                self.warnings.push(PluginWarning {
                    source: PluginSource::Global,
                    path: cfg_dir.to_string_lossy().into_owned(),
                    code: PluginWarningCode::IoError,
                    message: format!("failed to canonicalize global config directory: {err}"),
                });
                return;
            }
        };
        if !canonical_cfg.is_dir() {
            return;
        }

        let skills_root =
            match verify_existing_child_within_root(&canonical_cfg, SKILLS_DIR_NAME) {
                Ok(Some(path)) => path,
                Ok(None) => return,
                Err(DocError::PathTraversal { path }) => {
                    self.warnings.push(PluginWarning {
                        source: PluginSource::Global,
                        path: path.to_string_lossy().into_owned(),
                        code: PluginWarningCode::PathTraversal,
                        message: "global skills directory escapes config root via symlink"
                            .to_string(),
                    });
                    return;
                }
                Err(err) => {
                    self.warnings.push(PluginWarning {
                        source: PluginSource::Global,
                        path: canonical_cfg
                            .join(SKILLS_DIR_NAME)
                            .to_string_lossy()
                            .into_owned(),
                        code: PluginWarningCode::IoError,
                        message: err.to_string(),
                    });
                    return;
                }
            };

        if !skills_root.is_dir() {
            self.warnings.push(PluginWarning {
                source: PluginSource::Global,
                path: skills_root.to_string_lossy().into_owned(),
                code: PluginWarningCode::InvalidSkill,
                message: "global skills path exists but is not a directory".to_string(),
            });
            return;
        }

        self.scan_skills_root(&skills_root, SkillSource::Global, limits);
    }

    fn scan_project_skills_dir(&mut self, project_dir: &Path, limits: PluginParseLimits) {
        let canonical_proj = match fs::canonicalize(project_dir) {
            Ok(path) => path,
            Err(err) if err.kind() == ErrorKind::NotFound => return,
            Err(err) => {
                self.warnings.push(PluginWarning {
                    source: PluginSource::ProjectLocal,
                    path: project_dir.to_string_lossy().into_owned(),
                    code: PluginWarningCode::IoError,
                    message: format!("failed to canonicalize project directory: {err}"),
                });
                return;
            }
        };
        if !canonical_proj.is_dir() {
            return;
        }

        let plugins_root =
            match verify_existing_child_within_root(&canonical_proj, PLUGINS_DIR_NAME) {
                Ok(Some(path)) if path.is_dir() => path,
                Ok(_) => return,
                Err(_) => {
                    // Already warned by `scan_parent_plugins_dir`.
                    return;
                }
            };

        let skills_root =
            match verify_existing_child_within_root(&plugins_root, SKILLS_DIR_NAME) {
                Ok(Some(path)) => path,
                Ok(None) => return,
                Err(DocError::PathTraversal { path }) => {
                    self.warnings.push(PluginWarning {
                        source: PluginSource::ProjectLocal,
                        path: path.to_string_lossy().into_owned(),
                        code: PluginWarningCode::PathTraversal,
                        message: "project skills directory escapes plugins root via symlink"
                            .to_string(),
                    });
                    return;
                }
                Err(err) => {
                    self.warnings.push(PluginWarning {
                        source: PluginSource::ProjectLocal,
                        path: plugins_root
                            .join(SKILLS_DIR_NAME)
                            .to_string_lossy()
                            .into_owned(),
                        code: PluginWarningCode::IoError,
                        message: err.to_string(),
                    });
                    return;
                }
            };

        if !skills_root.starts_with(&canonical_proj) {
            self.warnings.push(PluginWarning {
                source: PluginSource::ProjectLocal,
                path: skills_root.to_string_lossy().into_owned(),
                code: PluginWarningCode::PathTraversal,
                message: "project skills directory escapes project root via symlink".to_string(),
            });
            return;
        }

        if !skills_root.is_dir() {
            self.warnings.push(PluginWarning {
                source: PluginSource::ProjectLocal,
                path: skills_root.to_string_lossy().into_owned(),
                code: PluginWarningCode::InvalidSkill,
                message: "project skills path exists but is not a directory".to_string(),
            });
            return;
        }

        self.scan_skills_root(&skills_root, SkillSource::Project, limits);
    }

    fn scan_skills_root(
        &mut self,
        skills_root: &Path,
        skill_source: SkillSource,
        limits: PluginParseLimits,
    ) {
        let warn_source = PluginSource::from(skill_source);
        let read_dir = match fs::read_dir(skills_root) {
            Ok(entries) => entries,
            Err(err) => {
                self.warnings.push(PluginWarning {
                    source: warn_source,
                    path: skills_root.to_string_lossy().into_owned(),
                    code: PluginWarningCode::IoError,
                    message: format!("failed to read skills directory: {err}"),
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
                        source: warn_source,
                        path: skills_root.to_string_lossy().into_owned(),
                        code: PluginWarningCode::IoError,
                        message: format!("failed to read skills directory entry: {err}"),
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
                    source: warn_source,
                    path: skills_root.to_string_lossy().into_owned(),
                    code: PluginWarningCode::TooManyFiles,
                    message: format!(
                        "skills directory exceeded maximum scanned entry limit ({})",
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
                    self.warnings.push(PluginWarning {
                        source: warn_source,
                        path: entry_path.to_string_lossy().into_owned(),
                        code: PluginWarningCode::PathTraversal,
                        message: "dangling symlink or unreadable skill entry rejected".to_string(),
                    });
                    continue;
                }
                Err(err) => {
                    self.warnings.push(PluginWarning {
                        source: warn_source,
                        path: entry_path.to_string_lossy().into_owned(),
                        code: PluginWarningCode::IoError,
                        message: format!("failed to resolve skill entry `{entry_name}`: {err}"),
                    });
                    continue;
                }
            };

            if !canonical_entry.starts_with(skills_root) {
                self.warnings.push(PluginWarning {
                    source: warn_source,
                    path: entry_path.to_string_lossy().into_owned(),
                    code: PluginWarningCode::PathTraversal,
                    message: "skill entry escapes skills root via symlink".to_string(),
                });
                continue;
            }

            if !canonical_entry.is_file() {
                continue;
            }

            let is_md = entry_path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("md"));
            if !is_md {
                continue;
            }

            let fallback_id = entry_path.file_stem().and_then(|s| s.to_str());
            self.load_skill_file(&canonical_entry, fallback_id, skill_source, limits);
        }

        if dir_truncated && !emitted_too_many {
            self.warnings.push(PluginWarning {
                source: warn_source,
                path: skills_root.to_string_lossy().into_owned(),
                code: PluginWarningCode::TooManyFiles,
                message: format!(
                    "skills directory exceeded maximum scanned entry limit ({})",
                    limits.max_files
                ),
            });
        }
    }

    fn load_skill_file(
        &mut self,
        skill_path: &Path,
        fallback_id: Option<&str>,
        skill_source: SkillSource,
        limits: PluginParseLimits,
    ) {
        let warn_source = PluginSource::from(skill_source);
        let doc_limits = ParseLimits {
            max_bytes: limits.max_skill_bytes,
            max_depth: limits.max_depth,
        };
        let bytes = match read_bounded_file(skill_path, doc_limits) {
            Ok(bytes) => bytes,
            Err(DocError::FileTooLarge { actual, max }) => {
                self.warnings.push(PluginWarning {
                    source: warn_source,
                    path: skill_path.to_string_lossy().into_owned(),
                    code: PluginWarningCode::SkillTooLarge,
                    message: format!(
                        "skill markdown exceeds size limit ({actual} bytes > {max} bytes)"
                    ),
                });
                return;
            }
            Err(err) => {
                self.warnings.push(PluginWarning {
                    source: warn_source,
                    path: skill_path.to_string_lossy().into_owned(),
                    code: PluginWarningCode::IoError,
                    message: err.to_string(),
                });
                return;
            }
        };

        match MarkdownSkill::parse_bytes(&bytes, fallback_id, limits.max_skill_bytes) {
            Ok(skill) => {
                self.register_skill(
                    skill,
                    skill_source,
                    Some(skill_path.to_string_lossy().into_owned()),
                );
            }
            Err(err) => {
                self.push_skill_warning(skill_path, warn_source, err);
            }
        }
    }

    fn load_global_skills_state_nonfatal(
        &mut self,
        cfg_dir: &Path,
        limits: PluginParseLimits,
    ) -> GlobalSkillsState {
        match GlobalSkillsState::load_with_limits(cfg_dir, limits) {
            Ok(state) => state,
            Err(err) => {
                let state_path = cfg_dir.join(SKILLS_STATE_FILE_NAME);
                self.push_skill_warning(&state_path, PluginSource::Global, err);
                GlobalSkillsState::empty()
            }
        }
    }

    fn load_project_skills_ext_nonfatal(&mut self, project_dir: &Path) -> Option<ProjectSkillsExt> {
        let canonical_proj = match fs::canonicalize(project_dir) {
            Ok(path) if path.is_dir() => path,
            _ => return None,
        };

        match verify_existing_child_within_root(&canonical_proj, PROJECT_FILE_NAME) {
            Ok(Some(_)) => {}
            Ok(None) => return None,
            Err(DocError::PathTraversal { path }) => {
                self.warnings.push(PluginWarning {
                    source: PluginSource::ProjectLocal,
                    path: path.to_string_lossy().into_owned(),
                    code: PluginWarningCode::PathTraversal,
                    message: "zonda.json escapes project root via symlink".to_string(),
                });
                return None;
            }
            Err(err) => {
                self.warnings.push(PluginWarning {
                    source: PluginSource::ProjectLocal,
                    path: canonical_proj
                        .join(PROJECT_FILE_NAME)
                        .to_string_lossy()
                        .into_owned(),
                    code: PluginWarningCode::IoError,
                    message: err.to_string(),
                });
                return None;
            }
        }

        let project = match load_project_dir_with_limits(&canonical_proj, ParseLimits::default()) {
            Ok((_dir, project)) => project,
            Err(err) => {
                self.warnings.push(PluginWarning {
                    source: PluginSource::ProjectLocal,
                    path: canonical_proj
                        .join(PROJECT_FILE_NAME)
                        .to_string_lossy()
                        .into_owned(),
                    code: PluginWarningCode::InvalidSkill,
                    message: format!("failed to read project skill overrides from zonda.json: {err}"),
                });
                return None;
            }
        };

        match read_project_skills_ext(&project) {
            Ok(ext) => ext,
            Err(err) => {
                self.push_skill_warning(
                    &canonical_proj.join(PROJECT_FILE_NAME),
                    PluginSource::ProjectLocal,
                    err,
                );
                None
            }
        }
    }

    fn push_skill_warning(
        &mut self,
        skill_path: &Path,
        source: PluginSource,
        err: PluginError,
    ) {
        let code = match &err {
            PluginError::SkillTooLarge { .. }
            | PluginError::ManifestTooLarge { .. }
            | PluginError::OutputTooLarge { .. }
            | PluginError::Doc(DocError::FileTooLarge { .. }) => PluginWarningCode::SkillTooLarge,
            PluginError::ShaderTooLarge { .. } => PluginWarningCode::ShaderTooLarge,
            PluginError::InvalidShader { .. } => PluginWarningCode::InvalidShader,
            PluginError::NestingTooDeep { .. }
            | PluginError::Doc(DocError::NestingTooDeep { .. }) => PluginWarningCode::NestingTooDeep,
            PluginError::MalformedSkill { .. }
            | PluginError::MalformedJson { .. }
            | PluginError::InvalidUtf8 { .. } => PluginWarningCode::MalformedSkill,
            PluginError::PathTraversal { .. }
            | PluginError::Doc(DocError::PathTraversal { .. }) => PluginWarningCode::PathTraversal,
            PluginError::UnsupportedSchemaVersion { .. }
            | PluginError::InvalidField { .. }
            | PluginError::PresetNotFound { .. }
            | PluginError::BrandKitNotFound { .. }
            | PluginError::VariableTypeMismatch { .. }
            | PluginError::ToolNotFound { .. }
            | PluginError::SkillNotFound { .. }
            | PluginError::CopyGuideNotFound { .. }
            | PluginError::CopyTemplateNotFound { .. }
            | PluginError::CaptionStyleNotFound { .. }
            | PluginError::ShaderNotFound { .. }
            | PluginError::MockBinaryNotFound
            | PluginError::Proto(_)
            | PluginError::Doc(DocError::InvalidField { .. })
            | PluginError::Doc(DocError::InvalidProjectName { .. }) => {
                PluginWarningCode::InvalidSkill
            }
            PluginError::Doc(_) | PluginError::Io { .. } => PluginWarningCode::IoError,
        };
        self.warnings.push(PluginWarning {
            source,
            path: skill_path.to_string_lossy().into_owned(),
            code,
            message: err.to_string(),
        });
    }
}

#[derive(Deserialize)]
struct TopLevelMediaToolProbe {
    #[serde(default)]
    binary: Option<serde_json::Value>,
    #[serde(default)]
    backend: Option<serde_json::Value>,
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

#[derive(Deserialize)]
struct TopLevelSocialCopyProbe {
    #[serde(default)]
    copy_guides: Option<serde_json::Value>,
    #[serde(default)]
    copy_templates: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct TopLevelCaptionStyleProbe {
    #[serde(default)]
    caption_styles: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct TopLevelShaderPackProbe {
    #[serde(default)]
    shaders: Option<serde_json::Value>,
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
        .map(|probe| probe.binary.is_some() || probe.backend.is_some())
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

fn looks_like_social_copy_manifest(bytes: &[u8], limits: PluginParseLimits) -> bool {
    if bytes.len() > limits.max_bytes {
        return false;
    }
    if validate_json_depth(bytes, limits.max_depth).is_err() {
        return false;
    }
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    serde_json::from_str::<TopLevelSocialCopyProbe>(text)
        .map(|probe| probe.copy_guides.is_some() || probe.copy_templates.is_some())
        .unwrap_or(false)
}

fn looks_like_caption_style_manifest(bytes: &[u8], limits: PluginParseLimits) -> bool {
    if bytes.len() > limits.max_bytes {
        return false;
    }
    if validate_json_depth(bytes, limits.max_depth).is_err() {
        return false;
    }
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    serde_json::from_str::<TopLevelCaptionStyleProbe>(text)
        .map(|probe| probe.caption_styles.is_some())
        .unwrap_or(false)
}

fn looks_like_shader_pack_manifest(bytes: &[u8], limits: PluginParseLimits) -> bool {
    if bytes.len() > limits.max_bytes {
        return false;
    }
    if validate_json_depth(bytes, limits.max_depth).is_err() {
        return false;
    }
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    serde_json::from_str::<TopLevelShaderPackProbe>(text)
        .map(|probe| probe.shaders.is_some())
        .unwrap_or(false)
}
