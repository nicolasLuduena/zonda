#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )
)]

mod builtin;
mod error;
mod manifest;
mod media_tool;
mod registry;

pub use builtin::{
    BUILTIN_PLATFORM_PRESETS_PLUGIN_ID, BUILTIN_WHISPER_PLUGIN_ID, BUILTIN_WHISPER_TOOL_ID,
    PRESET_ID_1_1, PRESET_ID_4_5, PRESET_ID_9_16, PRESET_ID_16_9,
    builtin_platform_presets_manifest, builtin_whisper_media_tool_manifest,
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
pub use registry::{
    LoadedPlugin, PLUGIN_MANIFEST_FILE_NAME, PLUGINS_DIR_NAME, PluginRegistry, PluginSource,
    PluginWarning, PluginWarningCode, ResolvedMediaTool, ResolvedPlatformPreset,
};
