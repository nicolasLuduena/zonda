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
mod registry;

pub use builtin::{
    BUILTIN_PLATFORM_PRESETS_PLUGIN_ID, PRESET_ID_1_1, PRESET_ID_4_5, PRESET_ID_9_16,
    PRESET_ID_16_9, builtin_platform_presets_manifest,
};
pub use error::PluginError;
pub use manifest::{
    AppliedPlatformPresetMetadata, DEFAULT_MAX_PLUGIN_FILES, DEFAULT_MAX_PLUGIN_MANIFEST_BYTES,
    DEFAULT_MAX_PLUGIN_MANIFEST_DEPTH, DEFAULT_MAX_PRESETS_PER_MANIFEST, ExportDefaults,
    NormalizedRect, PLATFORM_PRESET_EXT_NAMESPACE, PLUGIN_MANIFEST_SCHEMA_VERSION, PlatformPreset,
    PluginManifest, PluginParseLimits, SafeZoneGuides, composition_preset_ext_key,
    read_applied_platform_preset,
};
pub use registry::{
    LoadedPlugin, PLUGIN_MANIFEST_FILE_NAME, PLUGINS_DIR_NAME, PluginRegistry, PluginSource,
    PluginWarning, PluginWarningCode, ResolvedPlatformPreset,
};
