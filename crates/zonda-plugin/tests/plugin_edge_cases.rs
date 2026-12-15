use std::fs;
use std::path::Path;

use tempfile::TempDir;
use zonda_doc::{ExportFormat, Project};
use zonda_plugin::{
    ExportDefaults, PLUGIN_MANIFEST_FILE_NAME, PLUGIN_MANIFEST_SCHEMA_VERSION, PLUGINS_DIR_NAME,
    PlatformPreset, PluginError, PluginManifest, PluginParseLimits, PluginRegistry, PluginSource,
    PluginWarningCode, SafeZoneGuides, read_applied_platform_preset,
};
use zonda_time::FrameRate;

fn write_manifest(path: &Path, manifest: &PluginManifest) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent");
    }
    fs::write(
        path,
        serde_json::to_string_pretty(manifest).expect("serialize"),
    )
    .expect("write");
}

fn make_preset(id: &str, width: u32, height: u32) -> PlatformPreset {
    PlatformPreset {
        id: id.to_string(),
        name: format!("Preset {id}"),
        aspect_ratio: format!("{width}:{height}"),
        width,
        height,
        platforms: vec!["Custom".to_string()],
        export_defaults: ExportDefaults {
            format: ExportFormat::Png,
            frame_rate: FrameRate::FPS_30,
        },
        safe_zones: SafeZoneGuides::standard_90_80(),
    }
}

#[test]
fn same_plugin_id_override_replaces_stale_presets_and_rejects_duplicates() {
    let tmp = TempDir::new().expect("tempdir");
    let global_cfg = tmp.path().join("global");
    let project_dir = tmp.path().join("project");

    write_manifest(
        &global_cfg.join(PLUGINS_DIR_NAME).join("pack.json"),
        &PluginManifest {
            schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
            id: "shared.pack".to_string(),
            name: "Global Shared Pack".to_string(),
            version: "1.0.0".to_string(),
            description: None,
            platform_presets: vec![
                make_preset("only-in-v1", 640, 480),
                make_preset("kept-preset", 800, 800),
            ],
        },
    );

    // Project-local overrides `shared.pack` and drops `only-in-v1`.
    write_manifest(
        &project_dir.join(PLUGINS_DIR_NAME).join("pack.json"),
        &PluginManifest {
            schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
            id: "shared.pack".to_string(),
            name: "Project Shared Pack".to_string(),
            version: "2.0.0".to_string(),
            description: None,
            platform_presets: vec![make_preset("kept-preset", 1024, 1024)],
        },
    );

    let registry = PluginRegistry::discover(Some(&global_cfg), Some(&project_dir))
        .expect("discover merged");
    assert!(registry.warnings().is_empty());
    assert!(
        registry.platform_preset("only-in-v1").is_none(),
        "stale preset removed in higher-tier override of same plugin_id must be dropped"
    );
    let kept = registry
        .platform_preset("kept-preset")
        .expect("kept preset present");
    assert_eq!(kept.source, PluginSource::ProjectLocal);
    assert_eq!((kept.preset.width, kept.preset.height), (1024, 1024));

    // Duplicate preset IDs inside a single manifest are rejected.
    let dup_manifest = PluginManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: "dup.pack".to_string(),
        name: "Dup Pack".to_string(),
        version: "1.0.0".to_string(),
        description: None,
        platform_presets: vec![
            make_preset("same-id", 640, 480),
            make_preset("same-id", 800, 600),
        ],
    };
    assert!(matches!(
        dup_manifest.validate(),
        Err(PluginError::InvalidField {
            field: "manifest.platform_presets",
            ..
        })
    ));

    // Unknown preset lookup returns PresetNotFound.
    assert!(matches!(
        registry.apply_platform_preset_commands("nonexistent", "comp_1"),
        Err(PluginError::PresetNotFound { .. })
    ));
}

#[test]
fn symlinked_plugins_root_nested_symlink_and_max_files_limit_emit_warnings() {
    let tmp = TempDir::new().expect("tempdir");

    // 1. max_files bound (including read_dir truncation cap > 4 * max_files) emits TooManyFiles warning without panicking.
    let proj_many = tmp.path().join("proj-many");
    let many_plugins = proj_many.join(PLUGINS_DIR_NAME);
    fs::create_dir_all(&many_plugins).expect("create dir");
    for i in 0..12 {
        write_manifest(
            &many_plugins.join(format!("{i:02}.json")),
            &PluginManifest {
                schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
                id: format!("pack.{i}"),
                name: format!("Pack {i}"),
                version: "1.0.0".to_string(),
                description: None,
                platform_presets: Vec::new(),
            },
        );
    }
    let limited = PluginRegistry::discover_with_limits(
        None,
        Some(&proj_many),
        PluginParseLimits {
            max_files: 2,
            ..PluginParseLimits::default()
        },
    )
    .expect("discover with max_files=2");
    assert_eq!(
        limited
            .warnings()
            .iter()
            .filter(|w| w.code == PluginWarningCode::TooManyFiles)
            .count(),
        1,
        "expected exactly one TooManyFiles warning, got {:?}",
        limited.warnings()
    );

    #[cfg(unix)]
    {
        // 2. `plugins/` itself is a symlink escaping project_dir.
        let outside = tmp.path().join("outside-plugins");
        write_manifest(
            &outside.join("leak.json"),
            &PluginManifest {
                schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
                id: "leaked.root".to_string(),
                name: "Leaked".to_string(),
                version: "1.0.0".to_string(),
                description: None,
                platform_presets: Vec::new(),
            },
        );
        let proj_sym_root = tmp.path().join("proj-sym-root");
        fs::create_dir_all(&proj_sym_root).expect("create proj dir");
        std::os::unix::fs::symlink(&outside, proj_sym_root.join(PLUGINS_DIR_NAME))
            .expect("symlink plugins root");

        let reg_root = PluginRegistry::discover(None, Some(&proj_sym_root))
            .expect("discover symlinked plugins root");
        assert!(reg_root.plugin("leaked.root").is_none());
        assert!(
            reg_root
                .warnings()
                .iter()
                .any(|w| w.code == PluginWarningCode::PathTraversal)
        );

        // 3. `plugins/pack/plugin.json` is a symlink escaping `plugins/pack/`.
        let proj_nested = tmp.path().join("proj-nested");
        let pack_dir = proj_nested.join(PLUGINS_DIR_NAME).join("subpack");
        fs::create_dir_all(&pack_dir).expect("create subpack");
        std::os::unix::fs::symlink(
            outside.join("leak.json"),
            pack_dir.join(PLUGIN_MANIFEST_FILE_NAME),
        )
        .expect("symlink nested plugin.json");

        let reg_nested =
            PluginRegistry::discover(None, Some(&proj_nested)).expect("discover nested escape");
        assert!(reg_nested.plugin("leaked.root").is_none());
        assert!(
            reg_nested
                .warnings()
                .iter()
                .any(|w| w.code == PluginWarningCode::PathTraversal)
        );
    }
}

#[test]
fn read_applied_platform_preset_handles_absent_tampered_and_invalid_comp_id() {
    let mut project = Project::new("Ext Check", "2026-12-15T00:00:00Z").expect("project");
    assert_eq!(
        read_applied_platform_preset(&project, "comp_1").expect("absent ok"),
        None
    );

    assert!(read_applied_platform_preset(&project, "../bad").is_err());
    assert!(read_applied_platform_preset(&project, "bad comp").is_err());

    project.ext.insert(
        "zonda.platform_preset.comp_1".to_string(),
        serde_json::json!({ "unexpected": true }),
    );
    assert!(
        read_applied_platform_preset(&project, "comp_1").is_err(),
        "tampered ext payload must fail strict deserialization"
    );
}

#[test]
fn replacing_shadowing_plugin_without_preset_restores_lower_tier_builtin_preset() {
    let tmp = TempDir::new().expect("tempdir");
    let global_cfg = tmp.path().join("global");
    let project_dir = tmp.path().join("project");

    // Global plugin `acme.presets` shadows the built-in `9:16` preset and adds `acme-only`.
    write_manifest(
        &global_cfg.join(PLUGINS_DIR_NAME).join("acme.json"),
        &PluginManifest {
            schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
            id: "acme.presets".to_string(),
            name: "Acme Global Presets".to_string(),
            version: "1.0.0".to_string(),
            description: None,
            platform_presets: vec![
                make_preset("9:16", 720, 1280),
                make_preset("acme-only", 600, 600),
            ],
        },
    );

    // Project-local `acme.presets` replaces the global `acme.presets` WITHOUT redefining `9:16`.
    write_manifest(
        &project_dir.join(PLUGINS_DIR_NAME).join("acme.json"),
        &PluginManifest {
            schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
            id: "acme.presets".to_string(),
            name: "Acme Project Presets".to_string(),
            version: "2.0.0".to_string(),
            description: None,
            platform_presets: vec![make_preset("acme-project", 900, 900)],
        },
    );

    let registry = PluginRegistry::discover(Some(&global_cfg), Some(&project_dir))
        .expect("discover merged");
    assert!(registry.warnings().is_empty());

    // Built-in `9:16` must be restored rather than deleted!
    let restored_9_16 = registry
        .platform_preset("9:16")
        .expect("built-in 9:16 must be restored when shadowing plugin drops it");
    assert_eq!(restored_9_16.source, PluginSource::BuiltIn);
    assert_eq!(
        restored_9_16.plugin_id,
        zonda_plugin::BUILTIN_PLATFORM_PRESETS_PLUGIN_ID
    );
    assert_eq!((restored_9_16.preset.width, restored_9_16.preset.height), (1080, 1920));
    assert!(
        registry
            .apply_platform_preset_commands("9:16", "comp_main")
            .is_ok()
    );

    // `acme-only` (only in the replaced global plugin) is gone, while `acme-project` is active.
    assert!(registry.platform_preset("acme-only").is_none());
    let project_preset = registry
        .platform_preset("acme-project")
        .expect("project preset active");
    assert_eq!(project_preset.source, PluginSource::ProjectLocal);
}
