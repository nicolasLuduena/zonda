use std::collections::BTreeMap;

use zonda_doc::{
    CaptionAnimationMode, CaptionEasing, CaptionOutlineStyle, CaptionPillScope, CaptionPillStyle,
    CaptionScaleCurve, CaptionShadowStyle, CaptionStyle, ColorRgba, ExportFormat,
    MAX_COPY_IMPORT_BYTES, ShaderKind, ShaderParamSpec, ShaderParamValue, TextAlignment,
};
use zonda_time::FrameRate;

use crate::brand_kit::BrandKitManifest;
use crate::caption_style::{CaptionStylePackManifest, CaptionStylePreset};
use crate::error::PluginError;
use crate::manifest::{
    ExportDefaults, PLUGIN_MANIFEST_SCHEMA_VERSION, PlatformPreset, PluginManifest, SafeZoneGuides,
};
use crate::media_tool::{
    DEFAULT_MEDIA_TOOL_MAX_OUTPUT_BYTES, DEFAULT_MEDIA_TOOL_TIMEOUT_MS, MediaToolKind,
    MediaToolManifest, MediaToolOutputFormat,
};
use crate::media_tool_general::{
    DEFAULT_HTTP_MAX_DOWNLOAD_BYTES, DEFAULT_HTTP_MAX_POLL_ATTEMPTS,
    DEFAULT_HTTP_MAX_RESPONSE_BYTES, DEFAULT_HTTP_POLL_INTERVAL_MS, HttpAsyncBackendConfig,
    HttpMethod, HttpPollSpec, HttpResultSpec, HttpSubmitSpec, MediaToolBackend,
    SubprocessBackendConfig,
};
use crate::shader_pack::{ShaderPackEntry, ShaderPackManifest};
use crate::skill::{
    LocalizedSkillVariant, MarkdownSkill, SKILL_ID_AD_VARIANT_MATRIX, SKILL_ID_DESIGN_CHEAT_SHEET,
    SKILL_ID_HOOK_WRITER, SKILL_ID_REPURPOSER, SKILL_ID_VISUAL_BRAND_QA,
};
use crate::social_copy::{
    CopyTemplate, CopyTemplateKind, PlatformCopyGuide, SocialCopyManifest,
};

/// Canonical plugin ID for Zonda's built-in Platform Presets pack.
pub const BUILTIN_PLATFORM_PRESETS_PLUGIN_ID: &str = "zonda.builtin.platform-presets";

/// Canonical plugin ID for Zonda's built-in Brand Kits starter pack.
pub const BUILTIN_BRAND_KITS_PLUGIN_ID: &str = "zonda.builtin.brand-kits";

/// Canonical built-in starter Brand Kit ID ("Zonda Studio Ember" — warm crimson/amber palette).
pub const BUILTIN_BRAND_KIT_STUDIO_ID: &str = "zonda.brand.studio-ember";

/// Canonical built-in starter Brand Kit ID ("Cobalt Signal" — crisp cobalt/emerald palette).
pub const BUILTIN_BRAND_KIT_COBALT_ID: &str = "zonda.brand.cobalt-signal";

/// Canonical plugin ID for Zonda's built-in Whisper Media Tool pack.
pub const BUILTIN_WHISPER_PLUGIN_ID: &str = "zonda.builtin.whisper";

/// Canonical Media Tool ID for Zonda's built-in local Whisper transcription tool.
pub const BUILTIN_WHISPER_TOOL_ID: &str = "zonda.tool.whisper";

/// Canonical plugin ID for Zonda's built-in BYOK AI video generation starter template.
pub const BUILTIN_VIDEO_GEN_STARTER_PLUGIN_ID: &str = "zonda.builtin.video-gen-byok";

/// Canonical Media Tool ID for Zonda's built-in BYOK AI video generation starter template.
pub const BUILTIN_VIDEO_GEN_STARTER_TOOL_ID: &str = "zonda.tool.video-gen-byok";

/// Default named user secret key referenced by Zonda's built-in BYOK video generation template.
pub const BUILTIN_VIDEO_GEN_STARTER_SECRET_KEY: &str = "VIDEO_GEN_API_KEY";

/// Canonical starter template ID for a declarative BYOK HTTPS `image_gen` Media Tool
/// (disabled/unconfigured until installed by the user with a secret key).
pub const STARTER_IMAGE_GEN_BYOK_TOOL_ID: &str = "zonda.starter.image-gen-byok";

/// Canonical starter template ID for a declarative local subprocess `image_gen` Media Tool
/// (disabled/unconfigured until installed by the user with a local binary).
pub const STARTER_IMAGE_GEN_LOCAL_TOOL_ID: &str = "zonda.starter.image-gen-local";

/// Canonical plugin ID for Zonda's built-in Social Copy Helpers pack.
pub const BUILTIN_SOCIAL_COPY_PLUGIN_ID: &str = "zonda.builtin.social-copy";

/// Canonical plugin ID for Zonda's built-in Animated Caption Style Pack (`karaoke`, `word-highlight`, `pop`).
pub const BUILTIN_CAPTION_STYLES_PLUGIN_ID: &str = "zonda.builtin.caption-styles";

/// Canonical preset ID for Zonda's built-in Karaoke progressive-sweep animated caption style.
pub const CAPTION_STYLE_KARAOKE_ID: &str = "karaoke";

/// Canonical preset ID for Zonda's built-in Word-Highlight animated caption style.
pub const CAPTION_STYLE_WORD_HIGHLIGHT_ID: &str = "word-highlight";

/// Canonical preset ID for Zonda's built-in Pop emphasis animated caption style.
pub const CAPTION_STYLE_POP_ID: &str = "pop";

/// Canonical plugin ID for Zonda's built-in WGSL Shader Effects & Transitions Pack.
pub const BUILTIN_SHADER_PACK_PLUGIN_ID: &str = "zonda.builtin.shader-effects";

/// Canonical built-in WGSL color-grading & tint filter shader ID.
pub const SHADER_FILTER_COLOR_GRADE_ID: &str = "color-grade";

/// Canonical built-in WGSL radial vignette filter shader ID.
pub const SHADER_FILTER_VIGNETTE_ID: &str = "vignette";

/// Canonical built-in WGSL clip-to-clip crossfade transition shader ID.
pub const SHADER_TRANSITION_CROSSFADE_ID: &str = "crossfade";

/// Canonical built-in WGSL clip-to-clip horizontal wipe transition shader ID.
pub const SHADER_TRANSITION_WIPE_HORIZONTAL_ID: &str = "wipe-horizontal";

/// Canonical platform copy guide ID for TikTok captions.
pub const COPY_GUIDE_TIKTOK_ID: &str = "tiktok";

/// Canonical platform copy guide ID for Instagram Reels captions.
pub const COPY_GUIDE_REELS_ID: &str = "instagram-reels";

/// Canonical platform copy guide ID for YouTube Shorts descriptions.
pub const COPY_GUIDE_SHORTS_ID: &str = "youtube-shorts";

/// Canonical platform copy guide ID for LinkedIn posts.
pub const COPY_GUIDE_LINKEDIN_ID: &str = "linkedin";

/// Canonical platform copy guide ID for Instagram Carousel captions.
pub const COPY_GUIDE_CAROUSEL_ID: &str = "instagram-carousel";

/// Canonical platform copy guide ID for short-form X posts (280 graphemes).
pub const COPY_GUIDE_X_POST_ID: &str = "x-post";

/// Canonical starter copy template ID for TikTok hook + caption Markdown Copy Docs.
pub const COPY_TEMPLATE_TIKTOK_HOOK_ID: &str = "tiktok-hook-caption";

/// Canonical starter copy template ID for Instagram Reels caption Markdown Copy Docs.
pub const COPY_TEMPLATE_REELS_CAPTION_ID: &str = "reels-caption";

/// Canonical starter copy template ID for YouTube Shorts Markdown Copy Docs.
pub const COPY_TEMPLATE_SHORTS_POST_ID: &str = "shorts-post";

/// Canonical starter copy template ID for LinkedIn post Markdown Copy Docs.
pub const COPY_TEMPLATE_LINKEDIN_POST_ID: &str = "linkedin-post";

/// Canonical starter copy template ID for multi-slide Instagram Carousel Markdown Copy Docs.
pub const COPY_TEMPLATE_CAROUSEL_SLIDES_ID: &str = "carousel-slides";

/// Canonical preset ID for vertical 9:16 social video (TikTok, Instagram Reels, YouTube Shorts).
pub const PRESET_ID_9_16: &str = "9:16";

/// Canonical preset ID for portrait 4:5 social feed (Instagram Feed, LinkedIn).
pub const PRESET_ID_4_5: &str = "4:5";

/// Canonical preset ID for square 1:1 social feed (Instagram Feed, LinkedIn).
pub const PRESET_ID_1_1: &str = "1:1";

/// Canonical preset ID for widescreen 16:9 video and graphics (YouTube, LinkedIn).
pub const PRESET_ID_16_9: &str = "16:9";

/// Constructs the built-in Platform Presets declarative plugin manifest (`9:16`, `4:5`, `1:1`, `16:9`).
pub fn builtin_platform_presets_manifest() -> PluginManifest {
    PluginManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: BUILTIN_PLATFORM_PRESETS_PLUGIN_ID.to_string(),
        name: "Zonda Built-in Platform Presets".to_string(),
        version: "0.1.0".to_string(),
        description: Some(
            "Starter Platform Presets (9:16, 4:5, 1:1, 16:9) with 90% action-safe and 80% title-safe overlay guides."
                .to_string(),
        ),
        platform_presets: vec![
            PlatformPreset {
                id: PRESET_ID_9_16.to_string(),
                name: "Vertical Video (9:16)".to_string(),
                aspect_ratio: "9:16".to_string(),
                width: 1080,
                height: 1920,
                platforms: vec![
                    "TikTok".to_string(),
                    "Instagram Reels".to_string(),
                    "YouTube Shorts".to_string(),
                ],
                export_defaults: ExportDefaults {
                    format: ExportFormat::Png,
                    frame_rate: FrameRate::FPS_30,
                },
                safe_zones: SafeZoneGuides::standard_90_80(),
            },
            PlatformPreset {
                id: PRESET_ID_4_5.to_string(),
                name: "Feed Portrait (4:5)".to_string(),
                aspect_ratio: "4:5".to_string(),
                width: 1080,
                height: 1350,
                platforms: vec!["Instagram Feed".to_string(), "LinkedIn".to_string()],
                export_defaults: ExportDefaults {
                    format: ExportFormat::Png,
                    frame_rate: FrameRate::FPS_30,
                },
                safe_zones: SafeZoneGuides::standard_90_80(),
            },
            PlatformPreset {
                id: PRESET_ID_1_1.to_string(),
                name: "Square Feed (1:1)".to_string(),
                aspect_ratio: "1:1".to_string(),
                width: 1080,
                height: 1080,
                platforms: vec!["Instagram Feed".to_string(), "LinkedIn".to_string()],
                export_defaults: ExportDefaults {
                    format: ExportFormat::Png,
                    frame_rate: FrameRate::FPS_30,
                },
                safe_zones: SafeZoneGuides::standard_90_80(),
            },
            PlatformPreset {
                id: PRESET_ID_16_9.to_string(),
                name: "Widescreen (16:9)".to_string(),
                aspect_ratio: "16:9".to_string(),
                width: 1920,
                height: 1080,
                platforms: vec!["YouTube".to_string(), "LinkedIn".to_string()],
                export_defaults: ExportDefaults {
                    format: ExportFormat::Png,
                    frame_rate: FrameRate::FPS_30,
                },
                safe_zones: SafeZoneGuides::standard_90_80(),
            },
        ],
    }
}

/// Constructs the built-in declarative Whisper external-process Media Tool manifest (`whisper-cli`, ADR-0003).
pub fn builtin_whisper_media_tool_manifest() -> MediaToolManifest {
    MediaToolManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: BUILTIN_WHISPER_TOOL_ID.to_string(),
        name: "Local Whisper Transcription".to_string(),
        version: "0.1.0".to_string(),
        description: Some(
            "Declarative external-process Whisper CLI Media Tool supporting any BCP-47/ISO language tag (ADR-0003)."
                .to_string(),
        ),
        kind: MediaToolKind::Transcribe,
        binary: "whisper-cli".to_string(),
        args_template: vec![
            "-m".to_string(),
            "{model_path}".to_string(),
            "-l".to_string(),
            "{language_primary}".to_string(),
            "-f".to_string(),
            "{audio_path}".to_string(),
            "-of".to_string(),
            "{output_prefix}".to_string(),
            "--output-json-full".to_string(),
            "--split-on-word".to_string(),
        ],
        timeout_ms: DEFAULT_MEDIA_TOOL_TIMEOUT_MS,
        max_output_bytes: DEFAULT_MEDIA_TOOL_MAX_OUTPUT_BYTES,
        output_format: MediaToolOutputFormat::WhisperJson,
        default_model_path: None,
        backend: None,
    }
}

/// Constructs Zonda's built-in declarative BYOK `video_gen` starter manifest template.
///
/// Remains unconfigured until the user stores [`BUILTIN_VIDEO_GEN_STARTER_SECRET_KEY`] in the
/// user-scoped secret store or overrides the tool ID via Global/ProjectLocal `plugins/`.
pub fn builtin_video_gen_starter_manifest() -> MediaToolManifest {
    let mut headers = BTreeMap::new();
    headers.insert(
        "Authorization".to_string(),
        format!("Bearer ${{secret:{BUILTIN_VIDEO_GEN_STARTER_SECRET_KEY}}}"),
    );

    MediaToolManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: BUILTIN_VIDEO_GEN_STARTER_TOOL_ID.to_string(),
        name: "BYOK Cloud Video Generator".to_string(),
        version: "0.1.0".to_string(),
        description: Some(
            "Example declarative BYOK HTTPS submit/poll video generation manifest template. Save VIDEO_GEN_API_KEY in Providers & Keys or override with your preferred video API."
                .to_string(),
        ),
        kind: MediaToolKind::VideoGen,
        binary: String::new(),
        args_template: Vec::new(),
        timeout_ms: DEFAULT_MEDIA_TOOL_TIMEOUT_MS,
        max_output_bytes: DEFAULT_MEDIA_TOOL_MAX_OUTPUT_BYTES,
        output_format: MediaToolOutputFormat::BinaryArtifact,
        default_model_path: None,
        backend: Some(MediaToolBackend::HttpAsync(HttpAsyncBackendConfig {
            submit: HttpSubmitSpec {
                url: "https://api.provider.example/v1/video/generations".to_string(),
                method: HttpMethod::Post,
                headers: headers.clone(),
                body_template: serde_json::json!({
                    "prompt": "{prompt}",
                    "reference_image_path": "{reference_image_path}",
                    "end_frame_path": "{end_frame_path}",
                    "aspect_ratio": "{aspect_ratio}",
                    "duration_secs": "{duration_secs}",
                    "seed": "{seed}"
                }),
                job_id_path: Some("job_id".to_string()),
            },
            poll: Some(HttpPollSpec {
                url_template: "https://api.provider.example/v1/video/generations/{job_id}"
                    .to_string(),
                method: HttpMethod::Get,
                headers,
                interval_ms: DEFAULT_HTTP_POLL_INTERVAL_MS,
                max_attempts: DEFAULT_HTTP_MAX_POLL_ATTEMPTS,
                status_path: "status".to_string(),
                progress_path: Some("progress".to_string()),
                succeeded_values: vec!["succeeded".to_string(), "completed".to_string()],
                failed_values: vec!["failed".to_string(), "error".to_string()],
                error_path: Some("error".to_string()),
            }),
            result: HttpResultSpec {
                result_url_path: Some("output.url".to_string()),
                result_base64_path: None,
                output_extension: "mp4".to_string(),
            },
            timeout_ms: DEFAULT_MEDIA_TOOL_TIMEOUT_MS,
            max_response_bytes: DEFAULT_HTTP_MAX_RESPONSE_BYTES,
            max_download_bytes: DEFAULT_HTTP_MAX_DOWNLOAD_BYTES,
        })),
    }
}

/// Constructs an example declarative BYOK HTTPS `image_gen` Media Tool manifest template.
///
/// This template is NOT auto-registered by [`crate::PluginRegistry::discover`]; users install it
/// under their global or project `plugins/` directory and store `IMAGE_GEN_API_KEY` in the user
/// secret store.
pub fn starter_image_gen_byok_manifest() -> MediaToolManifest {
    let mut headers = BTreeMap::new();
    headers.insert(
        "Authorization".to_string(),
        "Bearer ${secret:IMAGE_GEN_API_KEY}".to_string(),
    );

    MediaToolManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: STARTER_IMAGE_GEN_BYOK_TOOL_ID.to_string(),
        name: "BYOK HTTPS Image Generator (Template)".to_string(),
        version: "0.1.0".to_string(),
        description: Some(
            "Example declarative HTTPS async-poll BYOK image_gen manifest template referencing ${secret:IMAGE_GEN_API_KEY}."
                .to_string(),
        ),
        kind: MediaToolKind::ImageGen,
        binary: String::new(),
        args_template: Vec::new(),
        timeout_ms: DEFAULT_MEDIA_TOOL_TIMEOUT_MS,
        max_output_bytes: DEFAULT_MEDIA_TOOL_MAX_OUTPUT_BYTES,
        output_format: MediaToolOutputFormat::BinaryArtifact,
        default_model_path: None,
        backend: Some(MediaToolBackend::HttpAsync(HttpAsyncBackendConfig {
            submit: HttpSubmitSpec {
                url: "https://api.example.com/v1/images/generations".to_string(),
                method: HttpMethod::Post,
                headers: headers.clone(),
                body_template: serde_json::json!({
                    "prompt": "{prompt}",
                    "negative_prompt": "{negative_prompt}",
                    "width": "{width}",
                    "height": "{height}",
                    "aspect_ratio": "{aspect_ratio}",
                    "seed": "{seed}"
                }),
                job_id_path: Some("job_id".to_string()),
            },
            poll: Some(HttpPollSpec {
                url_template: "https://api.example.com/v1/images/jobs/{job_id}".to_string(),
                method: HttpMethod::Get,
                headers,
                interval_ms: DEFAULT_HTTP_POLL_INTERVAL_MS,
                max_attempts: DEFAULT_HTTP_MAX_POLL_ATTEMPTS,
                status_path: "status".to_string(),
                progress_path: Some("progress".to_string()),
                succeeded_values: vec!["succeeded".to_string(), "completed".to_string()],
                failed_values: vec!["failed".to_string(), "error".to_string()],
                error_path: Some("error".to_string()),
            }),
            result: HttpResultSpec {
                result_url_path: Some("output.url".to_string()),
                result_base64_path: Some("output.b64_json".to_string()),
                output_extension: "png".to_string(),
            },
            timeout_ms: DEFAULT_MEDIA_TOOL_TIMEOUT_MS,
            max_response_bytes: DEFAULT_HTTP_MAX_RESPONSE_BYTES,
            max_download_bytes: MAX_COPY_IMPORT_BYTES as usize,
        })),
    }
}

/// Constructs an example declarative local external-process `image_gen` Media Tool manifest
/// template invoking an open-weight CLI binary directly via OS argv arrays (never via a shell).
///
/// This template is NOT auto-registered by [`crate::PluginRegistry::discover`].
pub fn starter_image_gen_local_manifest() -> MediaToolManifest {
    MediaToolManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: STARTER_IMAGE_GEN_LOCAL_TOOL_ID.to_string(),
        name: "Local CLI Image Generator (Template)".to_string(),
        version: "0.1.0".to_string(),
        description: Some(
            "Example declarative local subprocess image_gen manifest template for open-weight CLIs."
                .to_string(),
        ),
        kind: MediaToolKind::ImageGen,
        binary: String::new(),
        args_template: Vec::new(),
        timeout_ms: DEFAULT_MEDIA_TOOL_TIMEOUT_MS,
        max_output_bytes: DEFAULT_MEDIA_TOOL_MAX_OUTPUT_BYTES,
        output_format: MediaToolOutputFormat::BinaryArtifact,
        default_model_path: None,
        backend: Some(MediaToolBackend::Subprocess(SubprocessBackendConfig {
            binary: "sd-cli".to_string(),
            args_template: vec![
                "--prompt".to_string(),
                "{prompt}".to_string(),
                "--negative-prompt".to_string(),
                "{negative_prompt}".to_string(),
                "--width".to_string(),
                "{width}".to_string(),
                "--height".to_string(),
                "{height}".to_string(),
                "--aspect-ratio".to_string(),
                "{aspect_ratio}".to_string(),
                "--seed".to_string(),
                "{seed}".to_string(),
                "--output".to_string(),
                "{output_path}".to_string(),
            ],
            env: BTreeMap::new(),
            timeout_ms: DEFAULT_MEDIA_TOOL_TIMEOUT_MS,
            max_output_bytes: DEFAULT_MEDIA_TOOL_MAX_OUTPUT_BYTES,
            output_extension: Some("png".to_string()),
        })),
    }
}

/// Returns all built-in declarative `image_gen` starter manifest templates (BYOK HTTPS and local
/// subprocess). These are example templates and are never auto-registered by plugin discovery.
pub fn builtin_image_gen_starter_templates() -> Vec<MediaToolManifest> {
    vec![
        starter_image_gen_byok_manifest(),
        starter_image_gen_local_manifest(),
    ]
}
/// Constructs the built-in starter Brand Kit manifests (`zonda.brand.studio-ember` and
/// `zonda.brand.cobalt-signal`), kept strictly inside `zonda-plugin` (ADR-0001).
///
/// Typography tokens name only families `zonda-render` bundles, so a new Project renders them as
/// designed without importing fonts.
pub fn builtin_brand_kit_manifests() -> Vec<BrandKitManifest> {
    let studio_ember = BrandKitManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: BUILTIN_BRAND_KIT_STUDIO_ID.to_string(),
        name: "Zonda Studio Ember".to_string(),
        version: "0.1.0".to_string(),
        description: Some(
            "Warm crimson and amber creative studio starter Brand Kit.".to_string(),
        ),
        palette: BTreeMap::from([
            ("accent".to_string(), ColorRgba::from_u8(244, 162, 97, 255)),
            ("background".to_string(), ColorRgba::from_u8(15, 20, 25, 255)),
            ("primary".to_string(), ColorRgba::from_u8(230, 45, 58, 255)),
            ("secondary".to_string(), ColorRgba::from_u8(29, 53, 87, 255)),
            ("surface".to_string(), ColorRgba::from_u8(26, 34, 44, 255)),
            ("text".to_string(), ColorRgba::from_u8(248, 250, 252, 255)),
        ]),
        typography: BTreeMap::from([
            ("body".to_string(), "Liberation Sans".to_string()),
            ("heading".to_string(), "Liberation Sans".to_string()),
            ("mono".to_string(), "Liberation Mono".to_string()),
        ]),
        font_sizes: BTreeMap::from([("body".to_string(), 24.0), ("heading".to_string(), 56.0)]),
        logo_path: Some("assets/brand-ember-logo.png".to_string()),
        voice_notes: Some(
            "Bold, tactile, and direct. Lead with the creative outcome, keep sentences crisp, and avoid filler."
                .to_string(),
        ),
    };

    let cobalt_signal = BrandKitManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: BUILTIN_BRAND_KIT_COBALT_ID.to_string(),
        name: "Cobalt Signal".to_string(),
        version: "0.1.0".to_string(),
        description: Some(
            "High-contrast cobalt and emerald starter Brand Kit.".to_string(),
        ),
        palette: BTreeMap::from([
            ("accent".to_string(), ColorRgba::from_u8(56, 189, 248, 255)),
            ("background".to_string(), ColorRgba::from_u8(11, 17, 32, 255)),
            ("primary".to_string(), ColorRgba::from_u8(30, 88, 245, 255)),
            ("secondary".to_string(), ColorRgba::from_u8(16, 185, 129, 255)),
            ("surface".to_string(), ColorRgba::from_u8(22, 32, 51, 255)),
            ("text".to_string(), ColorRgba::from_u8(241, 245, 249, 255)),
        ]),
        typography: BTreeMap::from([
            ("body".to_string(), "Liberation Sans".to_string()),
            ("heading".to_string(), "Liberation Serif".to_string()),
            ("mono".to_string(), "Liberation Mono".to_string()),
        ]),
        font_sizes: BTreeMap::from([("body".to_string(), 22.0), ("heading".to_string(), 52.0)]),
        logo_path: Some("assets/brand-cobalt-logo.png".to_string()),
        voice_notes: Some(
            "Clear, analytical, and forward-looking. Emphasize precision, measurable proof, and calm authority."
                .to_string(),
        ),
    };

    vec![studio_ember, cobalt_signal]
}

const STARTER_SKILL_SOURCES: &[(&str, &[(&str, &str)])] = &[
    (
        SKILL_ID_HOOK_WRITER,
        &[
            ("en", include_str!("../skills/en/hook-writer.md")),
            ("es", include_str!("../skills/es/hook-writer.md")),
        ],
    ),
    (
        SKILL_ID_REPURPOSER,
        &[
            ("en", include_str!("../skills/en/repurposer.md")),
            ("es", include_str!("../skills/es/repurposer.md")),
        ],
    ),
    (
        SKILL_ID_AD_VARIANT_MATRIX,
        &[
            ("en", include_str!("../skills/en/ad-variant-matrix.md")),
            ("es", include_str!("../skills/es/ad-variant-matrix.md")),
        ],
    ),
    (
        SKILL_ID_VISUAL_BRAND_QA,
        &[
            ("en", include_str!("../skills/en/visual-brand-qa.md")),
            ("es", include_str!("../skills/es/visual-brand-qa.md")),
        ],
    ),
    (
        SKILL_ID_DESIGN_CHEAT_SHEET,
        &[
            ("en", include_str!("../skills/en/design-cheat-sheet.md")),
            ("es", include_str!("../skills/es/design-cheat-sheet.md")),
        ],
    ),
];

/// Constructs Zonda's five bundled Starter Markdown Skills (`hook-writer`, `repurposer`,
/// `ad-variant-matrix`, `visual-brand-qa`, `design-cheat-sheet`) with generic BCP-47 locale
/// variants (`en`, `es`).
pub fn builtin_starter_skills() -> Result<Vec<MarkdownSkill>, PluginError> {
    let mut skills = Vec::with_capacity(STARTER_SKILL_SOURCES.len());
    for &(expected_id, locale_entries) in STARTER_SKILL_SOURCES {
        let mut default_skill: Option<MarkdownSkill> = None;
        let mut localized = BTreeMap::new();

        for &(locale_tag, raw_md) in locale_entries {
            let parsed = MarkdownSkill::parse_str(raw_md, Some(expected_id))?;
            if parsed.id != expected_id {
                return Err(PluginError::InvalidField {
                    field: "skill.id",
                    reason: "bundled starter skill id does not match canonical starter id",
                });
            }
            localized.insert(
                locale_tag.to_string(),
                LocalizedSkillVariant {
                    name: parsed.name.clone(),
                    description: parsed.description.clone(),
                    body: parsed.body.clone(),
                    raw_markdown: parsed.raw_markdown.clone(),
                },
            );
            if locale_tag == "en" || default_skill.is_none() {
                default_skill = Some(parsed);
            }
        }

        let Some(mut base) = default_skill else {
            return Err(PluginError::InvalidField {
                field: "skill",
                reason: "bundled starter skill missing default locale entry",
            });
        };
        base.localized = localized;
        base.validate()?;
        skills.push(base);
    }
    Ok(skills)
}

/// Constructs the built-in declarative Social Copy Helpers manifest providing platform-aware
/// character-limit guides (TikTok, Instagram Reels, YouTube Shorts, LinkedIn, Instagram Carousel,
/// X) and starter Markdown templates with `en` and `es` BCP-47 bodies (ADR-0001).
pub fn builtin_social_copy_manifest() -> SocialCopyManifest {
    SocialCopyManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: BUILTIN_SOCIAL_COPY_PLUGIN_ID.to_string(),
        name: "Zonda Built-in Social Copy Helpers".to_string(),
        version: "0.1.0".to_string(),
        description: Some(
            "Declarative social platform character-limit guides and starter Markdown copy templates (hooks, captions, carousel slides, LinkedIn/short-form posts)."
                .to_string(),
        ),
        copy_guides: vec![
            PlatformCopyGuide {
                platform_id: COPY_GUIDE_TIKTOK_ID.to_string(),
                name: "TikTok Caption".to_string(),
                max_graphemes: 2200,
                warn_at_graphemes: Some(1870),
                hook_max_graphemes: Some(100),
                max_hashtags: Some(5),
                recommend_cta: true,
                notes: Some(
                    "Lead with a punchy hook in the first 100 graphemes and keep hashtags focused (3-5)."
                        .to_string(),
                ),
            },
            PlatformCopyGuide {
                platform_id: COPY_GUIDE_REELS_ID.to_string(),
                name: "Instagram Reels".to_string(),
                max_graphemes: 2200,
                warn_at_graphemes: Some(1870),
                hook_max_graphemes: Some(125),
                max_hashtags: Some(5),
                recommend_cta: true,
                notes: Some(
                    "Keep the opening line under 125 graphemes so the hook lands before the fold."
                        .to_string(),
                ),
            },
            PlatformCopyGuide {
                platform_id: COPY_GUIDE_SHORTS_ID.to_string(),
                name: "YouTube Shorts".to_string(),
                max_graphemes: 5000,
                warn_at_graphemes: Some(4250),
                hook_max_graphemes: Some(100),
                max_hashtags: Some(3),
                recommend_cta: true,
                notes: Some(
                    "Keep the Shorts title/opening hook tight (<= 100 graphemes) and use up to 3 focused hashtags."
                        .to_string(),
                ),
            },
            PlatformCopyGuide {
                platform_id: COPY_GUIDE_LINKEDIN_ID.to_string(),
                name: "LinkedIn Post".to_string(),
                max_graphemes: 3000,
                warn_at_graphemes: Some(2550),
                hook_max_graphemes: Some(210),
                max_hashtags: Some(5),
                recommend_cta: true,
                notes: Some(
                    "Front-load the insight within the first 210 graphemes before the 'see more' fold."
                        .to_string(),
                ),
            },
            PlatformCopyGuide {
                platform_id: COPY_GUIDE_CAROUSEL_ID.to_string(),
                name: "Instagram Carousel".to_string(),
                max_graphemes: 2200,
                warn_at_graphemes: Some(1870),
                hook_max_graphemes: Some(125),
                max_hashtags: Some(5),
                recommend_cta: true,
                notes: Some(
                    "Pair concise slide copy with a clear swipe hook and a save/share CTA."
                        .to_string(),
                ),
            },
            PlatformCopyGuide {
                platform_id: COPY_GUIDE_X_POST_ID.to_string(),
                name: "X Short Post".to_string(),
                max_graphemes: 280,
                warn_at_graphemes: Some(240),
                hook_max_graphemes: Some(120),
                max_hashtags: Some(2),
                recommend_cta: false,
                notes: Some(
                    "Strict 280-grapheme short-form post limit with 1-2 optional hashtags."
                        .to_string(),
                ),
            },
        ],
        copy_templates: vec![
            CopyTemplate {
                id: COPY_TEMPLATE_TIKTOK_HOOK_ID.to_string(),
                name: "TikTok Hook & Caption".to_string(),
                platform_id: COPY_GUIDE_TIKTOK_ID.to_string(),
                kind: CopyTemplateKind::Hook,
                default_path: "docs/tiktok-caption.md".to_string(),
                default_body: concat!(
                    "# TikTok Hook & Caption\n\n",
                    "## Hook\n",
                    "Stop scrolling — here is the fastest way to ship this cut.\n\n",
                    "## Caption\n",
                    "- Key takeaway 1\n",
                    "- Key takeaway 2\n\n",
                    "## CTA\n",
                    "Save this for your next edit and comment your favorite workflow below.\n\n",
                    "#creative #videoediting #zonda\n"
                )
                .to_string(),
                localized_bodies: BTreeMap::from([
                    (
                        "en".to_string(),
                        concat!(
                            "# TikTok Hook & Caption\n\n",
                            "## Hook\n",
                            "Stop scrolling — here is the fastest way to ship this cut.\n\n",
                            "## Caption\n",
                            "- Key takeaway 1\n",
                            "- Key takeaway 2\n\n",
                            "## CTA\n",
                            "Save this for your next edit and comment your favorite workflow below.\n\n",
                            "#creative #videoediting #zonda\n"
                        )
                        .to_string(),
                    ),
                    (
                        "es".to_string(),
                        concat!(
                            "# Gancho y Descripción para TikTok\n\n",
                            "## Gancho\n",
                            "¡Deja de hacer scroll! Así ahorras horas en tu edición diaria.\n\n",
                            "## Descripción\n",
                            "- Punto clave 1\n",
                            "- Punto clave 2\n\n",
                            "## Llamada a la acción\n",
                            "Guarda este video para tu próxima campaña y comenta qué te pareció.\n\n",
                            "#diseño #edición #campaña\n"
                        )
                        .to_string(),
                    ),
                ]),
                description: Some(
                    "Starter TikTok hook, caption bullets, CTA, and hashtag block.".to_string(),
                ),
            },
            CopyTemplate {
                id: COPY_TEMPLATE_REELS_CAPTION_ID.to_string(),
                name: "Instagram Reels Caption".to_string(),
                platform_id: COPY_GUIDE_REELS_ID.to_string(),
                kind: CopyTemplateKind::Caption,
                default_path: "docs/reels-caption.md".to_string(),
                default_body: concat!(
                    "# Instagram Reels Caption\n\n",
                    "## Hook\n",
                    "One small creative shift that doubles watch time.\n\n",
                    "## Story\n",
                    "Share the behind-the-scenes context and clear takeaway in 2-3 short lines.\n\n",
                    "## CTA\n",
                    "Share this with a teammate and follow for more studio breakdowns.\n\n",
                    "#reels #design #contentstudio\n"
                )
                .to_string(),
                localized_bodies: BTreeMap::from([
                    (
                        "en".to_string(),
                        concat!(
                            "# Instagram Reels Caption\n\n",
                            "## Hook\n",
                            "One small creative shift that doubles watch time.\n\n",
                            "## Story\n",
                            "Share the behind-the-scenes context and clear takeaway in 2-3 short lines.\n\n",
                            "## CTA\n",
                            "Share this with a teammate and follow for more studio breakdowns.\n\n",
                            "#reels #design #contentstudio\n"
                        )
                        .to_string(),
                    ),
                    (
                        "es".to_string(),
                        concat!(
                            "# Descripción para Instagram Reels\n\n",
                            "## Gancho\n",
                            "¿Sabías que un ajuste simple puede duplicar la retención?\n\n",
                            "## Historia\n",
                            "Cuenta el proceso creativo y el resultado en 2 o 3 líneas claras.\n\n",
                            "## Llamada a la acción\n",
                            "Comparte este reel con tu equipo y síguenos para más guías.\n\n",
                            "#reels #creación #diseño\n"
                        )
                        .to_string(),
                    ),
                ]),
                description: Some(
                    "Starter Instagram Reels caption with fold-safe hook, story, and CTA."
                        .to_string(),
                ),
            },
            CopyTemplate {
                id: COPY_TEMPLATE_SHORTS_POST_ID.to_string(),
                name: "YouTube Shorts Copy".to_string(),
                platform_id: COPY_GUIDE_SHORTS_ID.to_string(),
                kind: CopyTemplateKind::Post,
                default_path: "docs/shorts-copy.md".to_string(),
                default_body: concat!(
                    "# YouTube Shorts Copy\n\n",
                    "## Hook\n",
                    "How to build a reusable campaign workflow in under 60 seconds.\n\n",
                    "## Summary\n",
                    "Explain the core step-by-step highlight clearly.\n\n",
                    "## CTA\n",
                    "Subscribe for weekly breakdowns and check the link below.\n\n",
                    "#shorts #creator #workflow\n"
                )
                .to_string(),
                localized_bodies: BTreeMap::from([
                    (
                        "en".to_string(),
                        concat!(
                            "# YouTube Shorts Copy\n\n",
                            "## Hook\n",
                            "How to build a reusable campaign workflow in under 60 seconds.\n\n",
                            "## Summary\n",
                            "Explain the core step-by-step highlight clearly.\n\n",
                            "## CTA\n",
                            "Subscribe for weekly breakdowns and check the link below.\n\n",
                            "#shorts #creator #workflow\n"
                        )
                        .to_string(),
                    ),
                    (
                        "es".to_string(),
                        concat!(
                            "# Copy para YouTube Shorts\n\n",
                            "## Gancho\n",
                            "Cómo armar una campaña completa en menos de 60 segundos.\n\n",
                            "## Resumen\n",
                            "Explica el paso a paso principal con claridad y ritmo.\n\n",
                            "## Llamada a la acción\n",
                            "Suscríbete para más tutoriales y revisa el enlace abajo.\n\n",
                            "#shorts #producción #video\n"
                        )
                        .to_string(),
                    ),
                ]),
                description: Some(
                    "Starter YouTube Shorts title/hook, summary, and CTA.".to_string(),
                ),
            },
            CopyTemplate {
                id: COPY_TEMPLATE_LINKEDIN_POST_ID.to_string(),
                name: "LinkedIn Post".to_string(),
                platform_id: COPY_GUIDE_LINKEDIN_ID.to_string(),
                kind: CopyTemplateKind::Post,
                default_path: "docs/linkedin-post.md".to_string(),
                default_body: concat!(
                    "# LinkedIn Post\n\n",
                    "## Hook\n",
                    "Most creative teams lose half their week rebuilding the same deliverables.\n\n",
                    "## Body\n",
                    "1. Define one source of truth for layout and copy.\n",
                    "2. Adapt aspect ratios and locales without duplicating effort.\n",
                    "3. Review every change with deterministic snapshots.\n\n",
                    "## CTA\n",
                    "Tell us how your team manages multi-format launches in the comments.\n\n",
                    "#creativeops #designsystems #marketing\n"
                )
                .to_string(),
                localized_bodies: BTreeMap::from([
                    (
                        "en".to_string(),
                        concat!(
                            "# LinkedIn Post\n\n",
                            "## Hook\n",
                            "Most creative teams lose half their week rebuilding the same deliverables.\n\n",
                            "## Body\n",
                            "1. Define one source of truth for layout and copy.\n",
                            "2. Adapt aspect ratios and locales without duplicating effort.\n",
                            "3. Review every change with deterministic snapshots.\n\n",
                            "## CTA\n",
                            "Tell us how your team manages multi-format launches in the comments.\n\n",
                            "#creativeops #designsystems #marketing\n"
                        )
                        .to_string(),
                    ),
                    (
                        "es".to_string(),
                        concat!(
                            "# Publicación de LinkedIn\n\n",
                            "## Gancho\n",
                            "¿Por qué tantos equipos creativos pierden horas rehaciendo las mismas piezas?\n\n",
                            "## Desarrollo\n",
                            "1. Centraliza el diseño y los textos en un solo proyecto.\n",
                            "2. Adapta formatos e idiomas sin duplicar trabajo.\n",
                            "3. Revisa cada cambio con capturas reproducibles.\n\n",
                            "## Llamada a la acción\n",
                            "Cuéntanos en los comentarios cómo organiza tu equipo los lanzamientos.\n\n",
                            "#diseño #marketing #operaciones\n"
                        )
                        .to_string(),
                    ),
                ]),
                description: Some(
                    "Starter LinkedIn post with fold-safe hook, numbered insights, and discussion CTA."
                        .to_string(),
                ),
            },
            CopyTemplate {
                id: COPY_TEMPLATE_CAROUSEL_SLIDES_ID.to_string(),
                name: "Carousel Slide Copy".to_string(),
                platform_id: COPY_GUIDE_CAROUSEL_ID.to_string(),
                kind: CopyTemplateKind::Carousel,
                default_path: "docs/carousel-copy.md".to_string(),
                default_body: concat!(
                    "# Carousel Slide Copy\n\n",
                    "## Slide 1 — Cover Hook\n",
                    "5 steps to turn one shoot into a full multi-platform campaign.\n\n",
                    "## Slide 2 — Problem\n",
                    "Explain the bottleneck your audience feels right now.\n\n",
                    "## Slide 3 — Framework\n",
                    "Break down the repeatable system in crisp bullets.\n\n",
                    "## Slide 4 — Proof\n",
                    "Share one concrete metric or before/after takeaway.\n\n",
                    "## Slide 5 — CTA\n",
                    "Save this carousel for your next launch and share it with your team.\n\n",
                    "#carousel #socialcopy #branding\n"
                )
                .to_string(),
                localized_bodies: BTreeMap::from([
                    (
                        "en".to_string(),
                        concat!(
                            "# Carousel Slide Copy\n\n",
                            "## Slide 1 — Cover Hook\n",
                            "5 steps to turn one shoot into a full multi-platform campaign.\n\n",
                            "## Slide 2 — Problem\n",
                            "Explain the bottleneck your audience feels right now.\n\n",
                            "## Slide 3 — Framework\n",
                            "Break down the repeatable system in crisp bullets.\n\n",
                            "## Slide 4 — Proof\n",
                            "Share one concrete metric or before/after takeaway.\n\n",
                            "## Slide 5 — CTA\n",
                            "Save this carousel for your next launch and share it with your team.\n\n",
                            "#carousel #socialcopy #branding\n"
                        )
                        .to_string(),
                    ),
                    (
                        "es".to_string(),
                        concat!(
                            "# Copy para Carrusel\n\n",
                            "## Diapositiva 1 — Gancho de portada\n",
                            "5 pasos para convertir una producción en una campaña completa.\n\n",
                            "## Diapositiva 2 — Problema\n",
                            "Explica el cuello de botella que enfrenta tu audiencia hoy.\n\n",
                            "## Diapositiva 3 — Método\n",
                            "Resume el sistema paso a paso con frases breves.\n\n",
                            "## Diapositiva 4 — Prueba\n",
                            "Muestra un resultado concreto o una comparación clara.\n\n",
                            "## Diapositiva 5 — Llamada a la acción\n",
                            "Guarda este carrusel para tu próximo lanzamiento y compártelo.\n\n",
                            "#carrusel #contenido #marca\n"
                        )
                        .to_string(),
                    ),
                ]),
                description: Some(
                    "Starter 5-slide carousel copy outline with cover hook and closing CTA."
                        .to_string(),
                ),
            },
        ],
    }
}

/// Constructs the built-in declarative Animated Caption Style Pack (`karaoke`, `word-highlight`,
/// `pop`) kept strictly inside `zonda-plugin` (ADR-0001).
pub fn builtin_caption_styles_manifest() -> CaptionStylePackManifest {
    CaptionStylePackManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: BUILTIN_CAPTION_STYLES_PLUGIN_ID.to_string(),
        name: "Zonda Built-in Animated Caption Styles".to_string(),
        version: "0.1.0".to_string(),
        description: Some(
            "Declarative animated caption style pack (karaoke, word-highlight, pop) with color emphasis, scale pop curves, background pills, outlines, and drop shadows."
                .to_string(),
        ),
        caption_styles: vec![
            CaptionStylePreset {
                id: CAPTION_STYLE_KARAOKE_ID.to_string(),
                name: "Karaoke Sweep".to_string(),
                description: Some(
                    "Progressive left-to-right active-word karaoke color sweep over a translucent phrase pill with crisp outline and shadow."
                        .to_string(),
                ),
                style: CaptionStyle {
                    mode: CaptionAnimationMode::Karaoke,
                    font_family: "Liberation Sans".to_string(),
                    font_size: None,
                    font_weight: 700,
                    active_font_weight: 700,
                    alignment: TextAlignment::Center,
                    max_width: None,
                    max_words_per_line: 4,
                    max_gap_ticks: None,
                    base_color: ColorRgba::from_u8(248, 250, 252, 255),
                    active_color: ColorRgba::from_u8(250, 204, 21, 255),
                    spoken_color: ColorRgba::from_u8(253, 224, 71, 255),
                    scale_curve: CaptionScaleCurve {
                        base_scale: 1.0,
                        peak_scale: 1.06,
                        settle_scale: 1.03,
                        peak_at: 0.30,
                        easing: CaptionEasing::EaseOutCubic,
                    },
                    background_pill: Some(CaptionPillStyle {
                        scope: CaptionPillScope::Phrase,
                        color: ColorRgba::from_u8(15, 23, 42, 216),
                        padding_x: 14.0,
                        padding_y: 8.0,
                        corner_radius: 10.0,
                    }),
                    outline: Some(CaptionOutlineStyle {
                        color: ColorRgba::from_u8(11, 16, 32, 255),
                        width_px: 2.0,
                    }),
                    shadow: Some(CaptionShadowStyle {
                        color: ColorRgba::from_u8(0, 0, 0, 180),
                        offset_x: 0.0,
                        offset_y: 2.0,
                        blur_px: 2.0,
                    }),
                },
            },
            CaptionStylePreset {
                id: CAPTION_STYLE_WORD_HIGHLIGHT_ID.to_string(),
                name: "Word Highlight".to_string(),
                description: Some(
                    "High-contrast active-word pill highlight with crisp white typography, dark outline, and drop shadow."
                        .to_string(),
                ),
                style: CaptionStyle {
                    mode: CaptionAnimationMode::WordHighlight,
                    font_family: "Liberation Sans".to_string(),
                    font_size: None,
                    font_weight: 700,
                    active_font_weight: 700,
                    alignment: TextAlignment::Center,
                    max_width: None,
                    max_words_per_line: 4,
                    max_gap_ticks: None,
                    base_color: ColorRgba::from_u8(241, 245, 249, 255),
                    active_color: ColorRgba::from_u8(255, 255, 255, 255),
                    spoken_color: ColorRgba::from_u8(241, 245, 249, 255),
                    scale_curve: CaptionScaleCurve {
                        base_scale: 1.0,
                        peak_scale: 1.08,
                        settle_scale: 1.05,
                        peak_at: 0.25,
                        easing: CaptionEasing::EaseOutCubic,
                    },
                    background_pill: Some(CaptionPillStyle {
                        scope: CaptionPillScope::ActiveWord,
                        color: ColorRgba::from_u8(230, 45, 58, 235),
                        padding_x: 8.0,
                        padding_y: 4.0,
                        corner_radius: 8.0,
                    }),
                    outline: Some(CaptionOutlineStyle {
                        color: ColorRgba::from_u8(11, 16, 32, 255),
                        width_px: 2.0,
                    }),
                    shadow: Some(CaptionShadowStyle {
                        color: ColorRgba::from_u8(0, 0, 0, 180),
                        offset_x: 0.0,
                        offset_y: 2.0,
                        blur_px: 2.0,
                    }),
                },
            },
            CaptionStylePreset {
                id: CAPTION_STYLE_POP_ID.to_string(),
                name: "Pop Emphasis".to_string(),
                description: Some(
                    "Energetic spring-pop active-word scale curve with electric cyan emphasis, active-word pill, heavy outline, and drop shadow."
                        .to_string(),
                ),
                style: CaptionStyle {
                    mode: CaptionAnimationMode::Pop,
                    font_family: "Liberation Sans".to_string(),
                    font_size: None,
                    font_weight: 700,
                    active_font_weight: 700,
                    alignment: TextAlignment::Center,
                    max_width: None,
                    max_words_per_line: 3,
                    max_gap_ticks: None,
                    base_color: ColorRgba::from_u8(255, 255, 255, 255),
                    active_color: ColorRgba::from_u8(56, 189, 248, 255),
                    spoken_color: ColorRgba::from_u8(203, 213, 225, 255),
                    scale_curve: CaptionScaleCurve {
                        base_scale: 1.0,
                        peak_scale: 1.32,
                        settle_scale: 1.14,
                        peak_at: 0.28,
                        easing: CaptionEasing::SpringPop,
                    },
                    background_pill: Some(CaptionPillStyle {
                        scope: CaptionPillScope::ActiveWord,
                        color: ColorRgba::from_u8(30, 27, 75, 224),
                        padding_x: 10.0,
                        padding_y: 5.0,
                        corner_radius: 10.0,
                    }),
                    outline: Some(CaptionOutlineStyle {
                        color: ColorRgba::from_u8(9, 13, 22, 255),
                        width_px: 3.0,
                    }),
                    shadow: Some(CaptionShadowStyle {
                        color: ColorRgba::from_u8(0, 0, 0, 204),
                        offset_x: 0.0,
                        offset_y: 3.0,
                        blur_px: 3.0,
                    }),
                },
            },
        ],
    }
}

/// Built-in color grading & tint WGSL filter shader (`@fragment fn fs_filter`).
pub const BUILTIN_COLOR_GRADE_WGSL: &str = r#"
struct EffectUniforms {
    control: vec4<f32>,
    resolution: vec4<f32>,
    p0: vec4<f32>,
    p1: vec4<f32>,
    p2: vec4<f32>,
    p3: vec4<f32>,
}

@group(0) @binding(0)
var<uniform> params: EffectUniforms;

@group(1) @binding(0)
var input_tex: texture_2d<f32>;

@group(1) @binding(1)
var input_sampler: sampler;

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

@fragment
fn fs_filter(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    let texel = textureSample(input_tex, input_sampler, uv);
    let brightness = params.p1.x;
    let contrast = params.p1.y;
    let saturation = params.p1.z;
    let tint_strength = clamp(params.p1.w, 0.0, 1.0);

    var rgb = texel.rgb + vec3<f32>(brightness);
    rgb = (rgb - vec3<f32>(0.5)) * contrast + vec3<f32>(0.5);
    let luma = dot(rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
    rgb = mix(vec3<f32>(luma), rgb, saturation);
    rgb = mix(rgb, rgb * params.p0.rgb, tint_strength);
    let rgb_srgb = clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    let alpha = clamp(texel.a * params.control.y, 0.0, 1.0);
    let out_rgb = select(srgb_to_linear(rgb_srgb), rgb_srgb, params.control.z > 0.5);
    return vec4<f32>(out_rgb * alpha, alpha);
}
"#;

/// Built-in radial vignette WGSL filter shader (`@fragment fn fs_filter`).
pub const BUILTIN_VIGNETTE_WGSL: &str = r#"
struct EffectUniforms {
    control: vec4<f32>,
    resolution: vec4<f32>,
    p0: vec4<f32>,
    p1: vec4<f32>,
    p2: vec4<f32>,
    p3: vec4<f32>,
}

@group(0) @binding(0)
var<uniform> params: EffectUniforms;

@group(1) @binding(0)
var input_tex: texture_2d<f32>;

@group(1) @binding(1)
var input_sampler: sampler;

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

@fragment
fn fs_filter(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    let texel = textureSample(input_tex, input_sampler, uv);
    let strength = clamp(params.p0.x, 0.0, 1.0);
    let radius = max(params.p0.y, 0.05);
    let softness = max(params.p0.z, 0.01);
    let delta = (uv - vec2<f32>(0.5, 0.5)) * 2.0;
    let dist = length(delta);
    let vig = smoothstep(radius, radius + softness, dist) * strength;
    let rgb_srgb = clamp(mix(texel.rgb, params.p1.rgb, vig), vec3<f32>(0.0), vec3<f32>(1.0));
    let alpha = clamp(texel.a * params.control.y, 0.0, 1.0);
    let out_rgb = select(srgb_to_linear(rgb_srgb), rgb_srgb, params.control.z > 0.5);
    return vec4<f32>(out_rgb * alpha, alpha);
}
"#;

/// Built-in two-input clip-to-clip crossfade WGSL transition shader (`@fragment fn fs_transition`).
pub const BUILTIN_CROSSFADE_WGSL: &str = r#"
struct EffectUniforms {
    control: vec4<f32>,
    resolution: vec4<f32>,
    p0: vec4<f32>,
    p1: vec4<f32>,
    p2: vec4<f32>,
    p3: vec4<f32>,
}

@group(0) @binding(0)
var<uniform> params: EffectUniforms;

@group(1) @binding(0)
var from_tex: texture_2d<f32>;

@group(1) @binding(1)
var to_tex: texture_2d<f32>;

@group(1) @binding(2)
var input_sampler: sampler;

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

@fragment
fn fs_transition(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    let progress = clamp(params.control.x, 0.0, 1.0);
    let from_px = textureSample(from_tex, input_sampler, uv);
    let to_px = textureSample(to_tex, input_sampler, uv);
    // Weight each input's color by its alpha, so a transparent input does not darken the other.
    let mixed_a = mix(from_px.a, to_px.a, progress);
    let mixed_rgb = mix(from_px.rgb * from_px.a, to_px.rgb * to_px.a, progress) / max(mixed_a, 1e-6);
    let rgb_srgb = clamp(mixed_rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    let alpha = clamp(mixed_a * params.control.y, 0.0, 1.0);
    let out_rgb = select(srgb_to_linear(rgb_srgb), rgb_srgb, params.control.z > 0.5);
    return vec4<f32>(out_rgb * alpha, alpha);
}
"#;

/// Built-in two-input clip-to-clip horizontal wipe WGSL transition shader (`@fragment fn fs_transition`).
pub const BUILTIN_WIPE_HORIZONTAL_WGSL: &str = r#"
struct EffectUniforms {
    control: vec4<f32>,
    resolution: vec4<f32>,
    p0: vec4<f32>,
    p1: vec4<f32>,
    p2: vec4<f32>,
    p3: vec4<f32>,
}

@group(0) @binding(0)
var<uniform> params: EffectUniforms;

@group(1) @binding(0)
var from_tex: texture_2d<f32>;

@group(1) @binding(1)
var to_tex: texture_2d<f32>;

@group(1) @binding(2)
var input_sampler: sampler;

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

@fragment
fn fs_transition(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    let progress = clamp(params.control.x, 0.0, 1.0);
    let softness = clamp(params.p0.x, 0.0, 0.5);
    let from_px = textureSample(from_tex, input_sampler, uv);
    let to_px = textureSample(to_tex, input_sampler, uv);

    var mask: f32;
    if progress <= 0.0 {
        mask = 0.0;
    } else if progress >= 1.0 {
        mask = 1.0;
    } else if softness <= 0.0001 {
        mask = select(0.0, 1.0, uv.x <= progress);
    } else {
        mask = 1.0 - smoothstep(progress - softness, progress + softness, uv.x);
    }

    // Weight each input's color by its alpha, so a transparent input does not darken the other.
    let mixed_a = mix(from_px.a, to_px.a, mask);
    let mixed_rgb = mix(from_px.rgb * from_px.a, to_px.rgb * to_px.a, mask) / max(mixed_a, 1e-6);
    let rgb_srgb = clamp(mixed_rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    let alpha = clamp(mixed_a * params.control.y, 0.0, 1.0);
    let out_rgb = select(srgb_to_linear(rgb_srgb), rgb_srgb, params.control.z > 0.5);
    return vec4<f32>(out_rgb * alpha, alpha);
}
"#;

/// Returns the built-in declarative WGSL Shader Effects & Transitions Pack manifest.
pub fn builtin_shader_pack_manifest() -> ShaderPackManifest {
    ShaderPackManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: BUILTIN_SHADER_PACK_PLUGIN_ID.to_string(),
        name: "Zonda Built-in WGSL Shader Effects".to_string(),
        version: "1.0.0".to_string(),
        description: Some(
            "Validated starter runtime .wgsl filters (color-grade, vignette) and clip-to-clip transitions (crossfade, wipe-horizontal)."
                .to_string(),
        ),
        shaders: vec![
            ShaderPackEntry {
                id: SHADER_FILTER_COLOR_GRADE_ID.to_string(),
                name: "Color Grade & Tint".to_string(),
                description: Some(
                    "Single-input brightness, contrast, saturation, and RGB tint filter."
                        .to_string(),
                ),
                kind: ShaderKind::Filter,
                wgsl_file: None,
                wgsl_inline: Some(BUILTIN_COLOR_GRADE_WGSL.to_string()),
                params: vec![
                    ShaderParamSpec {
                        name: "tint".to_string(),
                        slot: 0,
                        component: 0,
                        default: ShaderParamValue::Color(ColorRgba::from_u8(255, 255, 255, 255)),
                        min: Some(0.0),
                        max: Some(1.0),
                    },
                    ShaderParamSpec {
                        name: "brightness".to_string(),
                        slot: 1,
                        component: 0,
                        default: ShaderParamValue::Float(0.0),
                        min: Some(-1.0),
                        max: Some(1.0),
                    },
                    ShaderParamSpec {
                        name: "contrast".to_string(),
                        slot: 1,
                        component: 1,
                        default: ShaderParamValue::Float(1.0),
                        min: Some(0.0),
                        max: Some(4.0),
                    },
                    ShaderParamSpec {
                        name: "saturation".to_string(),
                        slot: 1,
                        component: 2,
                        default: ShaderParamValue::Float(1.0),
                        min: Some(0.0),
                        max: Some(4.0),
                    },
                    ShaderParamSpec {
                        name: "tint_strength".to_string(),
                        slot: 1,
                        component: 3,
                        default: ShaderParamValue::Float(0.0),
                        min: Some(0.0),
                        max: Some(1.0),
                    },
                ],
            },
            ShaderPackEntry {
                id: SHADER_FILTER_VIGNETTE_ID.to_string(),
                name: "Radial Vignette".to_string(),
                description: Some("Single-input radial vignette darkening filter.".to_string()),
                kind: ShaderKind::Filter,
                wgsl_file: None,
                wgsl_inline: Some(BUILTIN_VIGNETTE_WGSL.to_string()),
                params: vec![
                    ShaderParamSpec {
                        name: "strength".to_string(),
                        slot: 0,
                        component: 0,
                        default: ShaderParamValue::Float(0.6),
                        min: Some(0.0),
                        max: Some(1.0),
                    },
                    ShaderParamSpec {
                        name: "radius".to_string(),
                        slot: 0,
                        component: 1,
                        default: ShaderParamValue::Float(0.75),
                        min: Some(0.05),
                        max: Some(1.5),
                    },
                    ShaderParamSpec {
                        name: "softness".to_string(),
                        slot: 0,
                        component: 2,
                        default: ShaderParamValue::Float(0.45),
                        min: Some(0.01),
                        max: Some(1.5),
                    },
                    ShaderParamSpec {
                        name: "color".to_string(),
                        slot: 1,
                        component: 0,
                        default: ShaderParamValue::Color(ColorRgba::from_u8(0, 0, 0, 255)),
                        min: Some(0.0),
                        max: Some(1.0),
                    },
                ],
            },
            ShaderPackEntry {
                id: SHADER_TRANSITION_CROSSFADE_ID.to_string(),
                name: "Crossfade Transition".to_string(),
                description: Some(
                    "Two-input clip-to-clip linear dissolve driven by exact zonda-time overlap progress."
                        .to_string(),
                ),
                kind: ShaderKind::Transition,
                wgsl_file: None,
                wgsl_inline: Some(BUILTIN_CROSSFADE_WGSL.to_string()),
                params: vec![],
            },
            ShaderPackEntry {
                id: SHADER_TRANSITION_WIPE_HORIZONTAL_ID.to_string(),
                name: "Horizontal Wipe Transition".to_string(),
                description: Some(
                    "Two-input left-to-right clip wipe with configurable edge softness driven by exact zonda-time overlap progress."
                        .to_string(),
                ),
                kind: ShaderKind::Transition,
                wgsl_file: None,
                wgsl_inline: Some(BUILTIN_WIPE_HORIZONTAL_WGSL.to_string()),
                params: vec![ShaderParamSpec {
                    name: "softness".to_string(),
                    slot: 0,
                    component: 0,
                    default: ShaderParamValue::Float(0.02),
                    min: Some(0.0),
                    max: Some(0.5),
                }],
            },
        ],
    }
}
