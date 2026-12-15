use zonda_doc::ExportFormat;
use zonda_time::FrameRate;

use crate::manifest::{
    ExportDefaults, PLUGIN_MANIFEST_SCHEMA_VERSION, PlatformPreset, PluginManifest, SafeZoneGuides,
};
use crate::media_tool::{
    DEFAULT_MEDIA_TOOL_MAX_OUTPUT_BYTES, DEFAULT_MEDIA_TOOL_TIMEOUT_MS, MediaToolKind,
    MediaToolManifest, MediaToolOutputFormat,
};

/// Canonical plugin ID for Zonda's built-in Platform Presets pack.
pub const BUILTIN_PLATFORM_PRESETS_PLUGIN_ID: &str = "zonda.builtin.platform-presets";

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
