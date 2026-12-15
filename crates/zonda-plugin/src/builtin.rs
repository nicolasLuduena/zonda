use std::collections::BTreeMap;

use zonda_doc::{ColorRgba, ExportFormat};
use zonda_time::FrameRate;

use crate::brand_kit::BrandKitManifest;
use crate::error::PluginError;
use crate::manifest::{
    ExportDefaults, PLUGIN_MANIFEST_SCHEMA_VERSION, PlatformPreset, PluginManifest, SafeZoneGuides,
};
use crate::media_tool::{
    DEFAULT_MEDIA_TOOL_MAX_OUTPUT_BYTES, DEFAULT_MEDIA_TOOL_TIMEOUT_MS, MediaToolKind,
    MediaToolManifest, MediaToolOutputFormat,
};
use crate::skill::{
    LocalizedSkillVariant, MarkdownSkill, SKILL_ID_AD_VARIANT_MATRIX, SKILL_ID_HOOK_WRITER,
    SKILL_ID_REPURPOSER, SKILL_ID_VISUAL_BRAND_QA,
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

/// Canonical Media Tool ID for Zonda's built-in local Whisper transcription tool (ADR-0003).
pub const BUILTIN_WHISPER_TOOL_ID: &str = "zonda.tool.whisper";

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
    }
}

/// Constructs the built-in starter Brand Kit manifests (`zonda.brand.studio-ember` and
/// `zonda.brand.cobalt-signal`), kept strictly inside `zonda-plugin` (ADR-0001).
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
            ("body".to_string(), "Source Sans 3".to_string()),
            ("heading".to_string(), "Inter".to_string()),
            ("mono".to_string(), "JetBrains Mono".to_string()),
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
            ("body".to_string(), "IBM Plex Sans".to_string()),
            ("heading".to_string(), "Space Grotesk".to_string()),
            ("mono".to_string(), "IBM Plex Mono".to_string()),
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
];

/// Constructs Zonda's four bundled Starter Markdown Skills (`hook-writer`, `repurposer`,
/// `ad-variant-matrix`, `visual-brand-qa`) with generic BCP-47 locale variants (`en`, `es`).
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
