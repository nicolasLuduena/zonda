#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )
)]

mod brand_kit;
mod builtin;
mod caption_style;
mod error;
mod manifest;
mod media_tool;
mod media_tool_general;
mod registry;
mod shader_pack;
mod skill;
mod social_copy;
mod video_gen;
mod wgsl_validate;

pub use brand_kit::{
    AppliedBrandKitMetadata, BRAND_KIT_EXT_NAMESPACE, BRAND_KIT_LOGO_VARIABLE_ID,
    BRAND_KIT_MANIFEST_FILE_NAME, BRAND_KIT_VOICE_NOTES_VARIABLE_ID, BrandKitManifest,
    MAX_BRAND_KIT_COLORS, MAX_BRAND_KIT_FONT_SIZES, MAX_BRAND_KIT_FONTS, MAX_BRAND_LOGO_PATH_BYTES,
    MAX_BRAND_TOKEN_KEY_BYTES, MAX_BRAND_VOICE_NOTES_BYTES, brand_kit_color_variable_id,
    brand_kit_font_size_variable_id, brand_kit_font_variable_id, brand_kit_pack_dir_name,
    parse_hex_color, read_applied_brand_kit, resolve_brand_kit_logo_path, validate_brand_logo_path,
    validate_optional_brand_logo_within_root,
};
pub use builtin::{
    BUILTIN_BRAND_KIT_COBALT_ID, BUILTIN_BRAND_KIT_STUDIO_ID, BUILTIN_BRAND_KITS_PLUGIN_ID,
    BUILTIN_CAPTION_STYLES_PLUGIN_ID, BUILTIN_COLOR_GRADE_WGSL, BUILTIN_CROSSFADE_WGSL,
    BUILTIN_PLATFORM_PRESETS_PLUGIN_ID, BUILTIN_SHADER_PACK_PLUGIN_ID,
    BUILTIN_SOCIAL_COPY_PLUGIN_ID, BUILTIN_VIDEO_GEN_STARTER_PLUGIN_ID,
    BUILTIN_VIDEO_GEN_STARTER_SECRET_KEY, BUILTIN_VIDEO_GEN_STARTER_TOOL_ID,
    BUILTIN_VIGNETTE_WGSL, BUILTIN_WHISPER_PLUGIN_ID, BUILTIN_WHISPER_TOOL_ID,
    BUILTIN_WIPE_HORIZONTAL_WGSL, CAPTION_STYLE_KARAOKE_ID, CAPTION_STYLE_POP_ID,
    CAPTION_STYLE_WORD_HIGHLIGHT_ID, COPY_GUIDE_CAROUSEL_ID, COPY_GUIDE_LINKEDIN_ID,
    COPY_GUIDE_REELS_ID, COPY_GUIDE_SHORTS_ID, COPY_GUIDE_TIKTOK_ID, COPY_GUIDE_X_POST_ID,
    COPY_TEMPLATE_CAROUSEL_SLIDES_ID, COPY_TEMPLATE_LINKEDIN_POST_ID,
    COPY_TEMPLATE_REELS_CAPTION_ID, COPY_TEMPLATE_SHORTS_POST_ID, COPY_TEMPLATE_TIKTOK_HOOK_ID,
    PRESET_ID_1_1, PRESET_ID_4_5, PRESET_ID_9_16, PRESET_ID_16_9, SHADER_FILTER_COLOR_GRADE_ID,
    SHADER_FILTER_VIGNETTE_ID, SHADER_TRANSITION_CROSSFADE_ID,
    SHADER_TRANSITION_WIPE_HORIZONTAL_ID, STARTER_IMAGE_GEN_BYOK_TOOL_ID,
    STARTER_IMAGE_GEN_LOCAL_TOOL_ID, builtin_brand_kit_manifests,
    builtin_caption_styles_manifest, builtin_image_gen_starter_templates,
    builtin_platform_presets_manifest, builtin_shader_pack_manifest, builtin_social_copy_manifest,
    builtin_starter_skills, builtin_video_gen_starter_manifest, builtin_whisper_media_tool_manifest,
    starter_image_gen_byok_manifest, starter_image_gen_local_manifest,
};
pub use caption_style::{
    ApplyCaptionStyleOptions, CAPTION_STYLE_MANIFEST_FILE_NAME, CaptionStylePackManifest,
    CaptionStylePreset, MAX_CAPTION_STYLE_DESCRIPTION_BYTES, MAX_CAPTION_STYLES_PER_MANIFEST,
    read_applied_caption_styles,
};
pub use error::PluginError;
pub use manifest::{
    AppliedPlatformPresetMetadata, DEFAULT_MAX_PLUGIN_FILES, DEFAULT_MAX_PLUGIN_MANIFEST_BYTES,
    DEFAULT_MAX_PLUGIN_MANIFEST_DEPTH, DEFAULT_MAX_PRESETS_PER_MANIFEST, ExportDefaults,
    NormalizedRect, PLATFORM_PRESET_EXT_NAMESPACE, PLUGIN_MANIFEST_SCHEMA_VERSION, PlatformPreset,
    PluginManifest, PluginParseLimits, SafeZoneGuides, composition_preset_ext_key,
    read_applied_platform_preset,
};
pub use media_tool::{
    CaptionLayoutOptions, DEFAULT_MEDIA_TOOL_MAX_OUTPUT_BYTES, DEFAULT_MEDIA_TOOL_TIMEOUT_MS,
    MAX_MEDIA_TOOL_OUTPUT_BYTES, MAX_MEDIA_TOOL_TIMEOUT_MS, MEDIA_TOOL_MANIFEST_FILE_NAME,
    MediaToolKind, MediaToolManifest, MediaToolOutputFormat, build_transcript_caption_commands,
    build_transcript_caption_transaction, find_mock_whisper_binary, parse_whisper_output_bytes,
};
pub use media_tool_general::{
    AUDIO_SYNTH_OUTPUT_EXTENSIONS, AUDIO_SYNTH_PLACEHOLDERS, DEFAULT_HTTP_MAX_DOWNLOAD_BYTES,
    DEFAULT_HTTP_MAX_POLL_ATTEMPTS, DEFAULT_HTTP_MAX_RESPONSE_BYTES,
    DEFAULT_HTTP_POLL_INTERVAL_MS, HttpAsyncBackendConfig, HttpEndpointPolicy, HttpMethod,
    HttpPollSpec, HttpResultSpec, HttpSubmitSpec, IMAGE_GEN_SUPPORTED_EXTENSIONS,
    MAX_HTTP_DOWNLOAD_BYTES, MAX_HTTP_POLL_ATTEMPTS, MAX_HTTP_POLL_INTERVAL_MS,
    MAX_HTTP_RESPONSE_BYTES, MEDIA_PROVENANCE_EXT_NAMESPACE, MEDIA_PROVENANCE_SCHEMA_VERSION,
    MEDIA_PROVENANCE_SOURCE_ASSET_ID_KEY, MIN_HTTP_POLL_INTERVAL_MS, MediaProvenanceEntry,
    MediaProvenanceExt, MediaToolBackend, MediaToolBackendKind, ParsedHttpEndpointUrl,
    SubprocessBackendConfig, find_mock_media_tool_binary, is_forbidden_endpoint_ip,
    is_sensitive_key_name, is_supported_audio_synth_extension, is_supported_image_gen_extension,
    parse_validated_download_url,
    parse_validated_http_endpoint_url, read_media_provenance_ext, validate_env_var_name,
    validate_http_download_url, validate_http_endpoint_url, validate_secret_key_name,
};
pub use registry::{
    LoadedPlugin, PLUGIN_MANIFEST_FILE_NAME, PLUGINS_DIR_NAME, PluginRegistry, PluginSource,
    PluginWarning, PluginWarningCode, ResolvedBrandKit, ResolvedCaptionStyle, ResolvedCopyGuide,
    ResolvedCopyTemplate, ResolvedMediaTool, ResolvedPlatformPreset, ResolvedShaderEffect,
};
pub use shader_pack::{
    ApplyClipTransitionOptions, ApplyShaderFilterOptions, MAX_SHADER_DESCRIPTION_BYTES,
    MAX_SHADERS_PER_MANIFEST, SHADER_PACK_MANIFEST_FILE_NAME, ShaderFilterTarget, ShaderPackEntry,
    ShaderPackManifest, build_apply_clip_transition_commands, build_apply_shader_filter_commands,
    build_shader_effects_transaction,
};
pub use video_gen::{
    ALLOWED_VIDEO_OUTPUT_EXTENSIONS, VIDEO_GEN_PLACEHOLDERS, validate_video_gen_manifest,
};
pub use wgsl_validate::validate_wgsl_shader_source;
pub use social_copy::{
    CopyGuideEvaluation, CopyLimitStatus, CopyLintCode, CopyLintDiagnostic, CopyLintSeverity,
    CopyTemplate, CopyTemplateInstantiateOptions, CopyTemplateKind, DEFAULT_COPY_WARN_PERCENT,
    MAX_COPY_GUIDE_CHAR_LIMIT, MAX_COPY_GUIDE_HASHTAG_LIMIT, MAX_COPY_GUIDES_PER_MANIFEST,
    MAX_COPY_HELPER_NOTES_BYTES, MAX_COPY_TEMPLATE_BODY_BYTES, MAX_COPY_TEMPLATE_LOCALES,
    MAX_COPY_TEMPLATES_PER_MANIFEST, PlatformCopyGuide, SOCIAL_COPY_MANIFEST_FILE_NAME,
    SocialCopyManifest, count_graphemes, count_hashtags, detect_cta, measure_hook_graphemes,
};
pub use skill::{
    BUILTIN_STARTER_SKILL_IDS, DEFAULT_MAX_DISABLED_SKILLS, DEFAULT_MAX_SKILL_BYTES,
    DEFAULT_MAX_SKILL_FRONTMATTER_BYTES, DEFAULT_MAX_SKILL_FRONTMATTER_LINES,
    DEFAULT_MAX_SKILL_TAGS, GlobalSkillsState, LocalizedSkillVariant, LocalizedSkillView,
    MarkdownSkill, ProjectSkillsExt, ResolvedSkill, SKILL_ID_AD_VARIANT_MATRIX,
    SKILL_ID_DESIGN_CHEAT_SHEET, SKILL_ID_HOOK_WRITER, SKILL_ID_REPURPOSER,
    SKILL_ID_VISUAL_BRAND_QA, SKILLS_DIR_NAME,
    SKILLS_EXT_NAMESPACE, SKILLS_STATE_FILE_NAME, SKILLS_STATE_SCHEMA_VERSION, SkillSource,
    SkillStateScope, build_set_project_skill_enabled_command,
    build_set_project_skill_enabled_transaction, read_project_skills_ext, validate_skill_id,
};
