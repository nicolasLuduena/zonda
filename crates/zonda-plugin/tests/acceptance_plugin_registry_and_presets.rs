use std::fs;
use std::path::Path;

use tempfile::TempDir;
use zonda_doc::{ColorRgba, Composition, CompositionKind, ExportFormat, Page, Project};
use zonda_plugin::{
    AppliedPlatformPresetMetadata, BUILTIN_PLATFORM_PRESETS_PLUGIN_ID,
    DEFAULT_MAX_PLUGIN_MANIFEST_BYTES, DEFAULT_MAX_PLUGIN_MANIFEST_DEPTH, ExportDefaults,
    NormalizedRect, PLATFORM_PRESET_EXT_NAMESPACE, PLUGIN_MANIFEST_FILE_NAME,
    PLUGIN_MANIFEST_SCHEMA_VERSION, PLUGINS_DIR_NAME, PRESET_ID_1_1, PRESET_ID_4_5,
    PRESET_ID_9_16, PRESET_ID_16_9, PlatformPreset, PluginError, PluginManifest,
    PluginParseLimits, PluginRegistry, PluginSource, PluginWarningCode, SafeZoneGuides,
    composition_preset_ext_key, read_applied_platform_preset,
};
use zonda_proto::Command;
use zonda_time::FrameRate;

fn sample_project_with_static_comp(comp_id: &str) -> Project {
    let mut project = Project::new("Preset Test", "2026-12-15T00:00:00Z").expect("new project");
    project.compositions.insert(
        comp_id.to_string(),
        Composition {
            id: comp_id.to_string(),
            name: "Main Comp".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page_1".to_string(),
                    name: "Page 1".to_string(),
                    width: 640,
                    height: 480,
                    background: ColorRgba::from_u8(20, 20, 24, 255),
                    layers: Vec::new(),
                }],
            },
        },
    );
    project
}

fn write_manifest(path: &Path, manifest: &PluginManifest) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create manifest parent dir");
    }
    let json = serde_json::to_string_pretty(manifest).expect("serialize manifest");
    fs::write(path, json).expect("write manifest file");
}

#[test]
fn discovers_four_builtin_platform_presets_with_dimensions_and_safe_zones() {
    let registry = PluginRegistry::discover(None, None).expect("discover builtins");
    assert!(
        registry.warnings().is_empty(),
        "builtin discovery should emit zero warnings: {:?}",
        registry.warnings()
    );

    let builtin_plugin = registry
        .plugin(BUILTIN_PLATFORM_PRESETS_PLUGIN_ID)
        .expect("builtin platform presets plugin registered");
    assert_eq!(builtin_plugin.source, PluginSource::BuiltIn);

    let expected = [
        (PRESET_ID_9_16, "9:16", 1080u32, 1920u32),
        (PRESET_ID_4_5, "4:5", 1080u32, 1350u32),
        (PRESET_ID_1_1, "1:1", 1080u32, 1080u32),
        (PRESET_ID_16_9, "16:9", 1920u32, 1080u32),
    ];

    for (id, aspect_ratio, width, height) in expected {
        let resolved = registry
            .platform_preset(id)
            .unwrap_or_else(|| panic!("missing builtin preset `{id}`"));
        assert_eq!(resolved.source, PluginSource::BuiltIn);
        assert_eq!(resolved.plugin_id, BUILTIN_PLATFORM_PRESETS_PLUGIN_ID);
        assert_eq!(resolved.preset.aspect_ratio, aspect_ratio);
        assert_eq!(resolved.preset.width, width);
        assert_eq!(resolved.preset.height, height);
        assert!(
            !resolved.preset.platforms.is_empty(),
            "preset `{id}` must declare target platforms"
        );
        assert_eq!(
            resolved.preset.safe_zones.action_safe,
            NormalizedRect {
                x: 0.05,
                y: 0.05,
                width: 0.90,
                height: 0.90,
            }
        );
        assert_eq!(
            resolved.preset.safe_zones.title_safe,
            NormalizedRect {
                x: 0.10,
                y: 0.10,
                width: 0.80,
                height: 0.80,
            }
        );
    }
}

#[test]
fn discovery_precedence_project_local_overrides_global_overrides_builtin() {
    let tmp = TempDir::new().expect("tempdir");
    let global_cfg = tmp.path().join("global-config");
    let project_dir = tmp.path().join("my-project");
    let global_plugins = global_cfg.join(PLUGINS_DIR_NAME);
    let project_plugins = project_dir.join(PLUGINS_DIR_NAME);

    // Global overrides 9:16 and adds a custom global preset via `<plugins>/<name>.json`.
    let global_manifest = PluginManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: "user.global.social".to_string(),
        name: "Global Social Overrides".to_string(),
        version: "1.0.0".to_string(),
        description: Some("Global user presets".to_string()),
        platform_presets: vec![
            PlatformPreset {
                id: PRESET_ID_9_16.to_string(),
                name: "Global 9:16 Override".to_string(),
                aspect_ratio: "9:16".to_string(),
                width: 720,
                height: 1280,
                platforms: vec!["TikTok".to_string()],
                export_defaults: ExportDefaults {
                    format: ExportFormat::Png,
                    frame_rate: FrameRate::FPS_60,
                },
                safe_zones: SafeZoneGuides::standard_90_80(),
            },
            PlatformPreset {
                id: "custom-global".to_string(),
                name: "Global Ultrawide".to_string(),
                aspect_ratio: "21:9".to_string(),
                width: 2560,
                height: 1080,
                platforms: vec!["YouTube".to_string()],
                export_defaults: ExportDefaults {
                    format: ExportFormat::Png,
                    frame_rate: FrameRate::FPS_24,
                },
                safe_zones: SafeZoneGuides::standard_90_80(),
            },
        ],
    };
    write_manifest(&global_plugins.join("global-social.json"), &global_manifest);

    // First verify global overrides builtin when no project-local override exists.
    let global_only = PluginRegistry::discover(Some(&global_cfg), Some(&project_dir))
        .expect("discover global");
    assert!(global_only.warnings().is_empty());
    let g_9_16 = global_only
        .platform_preset(PRESET_ID_9_16)
        .expect("9:16 preset");
    assert_eq!(g_9_16.source, PluginSource::Global);
    assert_eq!(g_9_16.preset.width, 720);
    assert_eq!(g_9_16.preset.height, 1280);
    assert_eq!(
        global_only
            .platform_preset("custom-global")
            .expect("custom-global")
            .source,
        PluginSource::Global
    );
    assert_eq!(
        global_only
            .platform_preset(PRESET_ID_16_9)
            .expect("16:9 stays builtin")
            .source,
        PluginSource::BuiltIn
    );

    // Project-local overrides 9:16 via `<plugins>/<pack>/plugin.json` and adds a project preset.
    let project_manifest = PluginManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: "project.local.social".to_string(),
        name: "Project Local Presets".to_string(),
        version: "2.0.0".to_string(),
        description: None,
        platform_presets: vec![
            PlatformPreset {
                id: PRESET_ID_9_16.to_string(),
                name: "Project 4K Vertical".to_string(),
                aspect_ratio: "9:16".to_string(),
                width: 2160,
                height: 3840,
                platforms: vec!["TikTok".to_string(), "Instagram Reels".to_string()],
                export_defaults: ExportDefaults {
                    format: ExportFormat::Png,
                    frame_rate: FrameRate::FPS_60,
                },
                safe_zones: SafeZoneGuides {
                    action_safe: NormalizedRect {
                        x: 0.06,
                        y: 0.08,
                        width: 0.88,
                        height: 0.84,
                    },
                    title_safe: NormalizedRect {
                        x: 0.12,
                        y: 0.14,
                        width: 0.76,
                        height: 0.72,
                    },
                },
            },
            PlatformPreset {
                id: "project-banner".to_string(),
                name: "LinkedIn Banner".to_string(),
                aspect_ratio: "4:1".to_string(),
                width: 1584,
                height: 396,
                platforms: vec!["LinkedIn".to_string()],
                export_defaults: ExportDefaults {
                    format: ExportFormat::Png,
                    frame_rate: FrameRate::FPS_30,
                },
                safe_zones: SafeZoneGuides::standard_90_80(),
            },
        ],
    };
    write_manifest(
        &project_plugins
            .join("local-pack")
            .join(PLUGIN_MANIFEST_FILE_NAME),
        &project_manifest,
    );

    let merged = PluginRegistry::discover(Some(&global_cfg), Some(&project_dir))
        .expect("discover merged");
    assert!(merged.warnings().is_empty());

    let p_9_16 = merged.platform_preset(PRESET_ID_9_16).expect("9:16 preset");
    assert_eq!(p_9_16.source, PluginSource::ProjectLocal);
    assert_eq!(p_9_16.plugin_id, "project.local.social");
    assert_eq!(p_9_16.preset.width, 2160);
    assert_eq!(p_9_16.preset.height, 3840);
    assert_eq!(p_9_16.preset.safe_zones.title_safe.x, 0.12);

    assert_eq!(
        merged
            .platform_preset("custom-global")
            .expect("custom global retained")
            .source,
        PluginSource::Global
    );
    assert_eq!(
        merged
            .platform_preset("project-banner")
            .expect("project-banner present")
            .source,
        PluginSource::ProjectLocal
    );
    assert_eq!(
        merged
            .platform_preset(PRESET_ID_4_5)
            .expect("4:5 builtin retained")
            .source,
        PluginSource::BuiltIn
    );
}

#[test]
fn applying_all_four_builtin_presets_emits_valid_proto_commands_without_mutating_doc() {
    let registry = PluginRegistry::discover(None, None).expect("discover builtins");
    let mut project = sample_project_with_static_comp("comp_main");
    let before_json = project.to_json_pretty().expect("serialize before");

    for (preset_id, exp_w, exp_h) in [
        (PRESET_ID_9_16, 1080u32, 1920u32),
        (PRESET_ID_4_5, 1080u32, 1350u32),
        (PRESET_ID_1_1, 1080u32, 1080u32),
        (PRESET_ID_16_9, 1920u32, 1080u32),
    ] {
        let commands = registry
            .apply_platform_preset_commands(preset_id, "comp_main")
            .unwrap_or_else(|err| panic!("apply commands for {preset_id}: {err}"));
        assert_eq!(commands.len(), 2);

        for cmd in &commands {
            cmd.validate().expect("generated command must validate");
        }

        assert_eq!(
            commands[0],
            Command::ResizeComposition {
                composition_id: "comp_main".to_string(),
                width: exp_w,
                height: exp_h,
            }
        );

        let expected_ns =
            composition_preset_ext_key("comp_main").expect("valid preset ext namespace");
        assert!(expected_ns.starts_with(PLATFORM_PRESET_EXT_NAMESPACE));

        match &commands[1] {
            Command::SetProjectExt {
                namespace,
                value: Some(val),
            } => {
                assert_eq!(namespace, &expected_ns);
                // Simulate storing ext value and verify typed round-trip reader.
                project.ext.insert(namespace.clone(), val.clone());
                let applied: AppliedPlatformPresetMetadata =
                    read_applied_platform_preset(&project, "comp_main")
                        .expect("read applied metadata")
                        .expect("metadata present");
                assert_eq!(applied.preset_id, preset_id);
                assert_eq!(applied.width, exp_w);
                assert_eq!(applied.height, exp_h);
                assert_eq!(applied.safe_zones, SafeZoneGuides::standard_90_80());
            }
            other => panic!("expected SetProjectExt with Some(value), got {other:?}"),
        }

        let tx = registry
            .build_apply_platform_preset_transaction(preset_id, "comp_main")
            .expect("build transaction");
        tx.validate().expect("transaction must validate");
        assert_eq!(tx.commands, commands);
    }

    // Clear simulated ext insertion and verify original project wasn't mutated by zonda-plugin itself.
    project.ext.clear();
    assert_eq!(project.to_json_pretty().expect("serialize after"), before_json);
}

#[test]
fn adversarial_untrusted_manifests_emit_structured_warnings_and_never_panic() {
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = tmp.path().join("project");
    let plugins_dir = project_dir.join(PLUGINS_DIR_NAME);
    fs::create_dir_all(&plugins_dir).expect("create plugins dir");

    // 1. Oversized manifest (> DEFAULT_MAX_PLUGIN_MANIFEST_BYTES)
    let oversized_path = plugins_dir.join("01_oversized.json");
    let oversized_payload = format!(
        "{{\"schema_version\":1,\"id\":\"big\",\"name\":\"{}\",\"version\":\"1.0.0\"}}",
        "a".repeat(DEFAULT_MAX_PLUGIN_MANIFEST_BYTES + 1024)
    );
    fs::write(&oversized_path, &oversized_payload).expect("write oversized");

    // Direct parser also rejects oversized input before deserialization.
    let direct_oversize = PluginManifest::from_json_bytes(oversized_payload.as_bytes());
    assert!(
        matches!(direct_oversize, Err(PluginError::ManifestTooLarge { .. })),
        "expected ManifestTooLarge, got {direct_oversize:?}"
    );

    // 2. Deeply nested JSON (> DEFAULT_MAX_PLUGIN_MANIFEST_DEPTH)
    let deep_depth = DEFAULT_MAX_PLUGIN_MANIFEST_DEPTH + 16;
    let deep_json = format!("{}{}", "[".repeat(deep_depth), "]".repeat(deep_depth));
    fs::write(plugins_dir.join("02_deep.json"), &deep_json).expect("write deep");
    let direct_deep = PluginManifest::from_json_bytes(deep_json.as_bytes());
    assert!(
        matches!(direct_deep, Err(PluginError::NestingTooDeep { .. })),
        "expected NestingTooDeep, got {direct_deep:?}"
    );

    // 3. Malformed JSON syntax
    fs::write(plugins_dir.join("03_malformed.json"), b"{not valid json")
        .expect("write malformed");

    // 4. Invalid UTF-8 bytes
    fs::write(plugins_dir.join("04_bad_utf8.json"), &[0xff, 0xfe, 0x00, 0x80])
        .expect("write bad utf8");

    // 5. Path-traversing identifier inside manifest
    fs::write(
        plugins_dir.join("05_traversal_id.json"),
        r#"{
            "schema_version": 1,
            "id": "../escape-plugin",
            "name": "Bad ID",
            "version": "1.0.0",
            "platform_presets": []
        }"#,
    )
    .expect("write traversal id");

    // 6. Invalid safe-zone bounds / zero dimensions
    fs::write(
        plugins_dir.join("06_invalid_bounds.json"),
        r#"{
            "schema_version": 1,
            "id": "bad.bounds",
            "name": "Bad Bounds",
            "version": "1.0.0",
            "platform_presets": [{
                "id": "bad-rect",
                "name": "Bad",
                "aspect_ratio": "1:1",
                "width": 1080,
                "height": 1080,
                "platforms": ["Test"],
                "export_defaults": { "format": "png", "frame_rate": { "num": 30, "den": 1 } },
                "safe_zones": {
                    "action_safe": { "x": 0.5, "y": 0.5, "width": 0.9, "height": 0.9 },
                    "title_safe": { "x": 0.1, "y": 0.1, "width": 0.8, "height": 0.8 }
                }
            }]
        }"#,
    )
    .expect("write bad bounds");

    // 7. Symlink file escaping plugins/ root (Unix)
    #[cfg(unix)]
    {
        let outside_file = tmp.path().join("outside_secret.json");
        let valid_outside = PluginManifest {
            schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
            id: "escaped.plugin".to_string(),
            name: "Escaped".to_string(),
            version: "1.0.0".to_string(),
            description: None,
            platform_presets: Vec::new(),
        };
        write_manifest(&outside_file, &valid_outside);
        std::os::unix::fs::symlink(&outside_file, plugins_dir.join("07_symlink_escape.json"))
            .expect("create escaping file symlink");

        let outside_dir = tmp.path().join("outside_dir");
        write_manifest(
            &outside_dir.join(PLUGIN_MANIFEST_FILE_NAME),
            &PluginManifest {
                schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
                id: "escaped.dir.plugin".to_string(),
                name: "Escaped Dir".to_string(),
                version: "1.0.0".to_string(),
                description: None,
                platform_presets: Vec::new(),
            },
        );
        std::os::unix::fs::symlink(&outside_dir, plugins_dir.join("08_symlink_dir"))
            .expect("create escaping dir symlink");
    }

    // 8. Valid sibling manifest must STILL load cleanly alongside all bad manifests!
    let sibling_manifest = PluginManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: "project.good.sibling".to_string(),
        name: "Good Sibling".to_string(),
        version: "1.0.0".to_string(),
        description: None,
        platform_presets: vec![PlatformPreset {
            id: "good-sibling-preset".to_string(),
            name: "Good Sibling Preset".to_string(),
            aspect_ratio: "16:9".to_string(),
            width: 1280,
            height: 720,
            platforms: vec!["YouTube".to_string()],
            export_defaults: ExportDefaults {
                format: ExportFormat::Png,
                frame_rate: FrameRate::FPS_30,
            },
            safe_zones: SafeZoneGuides::standard_90_80(),
        }],
    };
    write_manifest(&plugins_dir.join("09_good_sibling.json"), &sibling_manifest);

    let registry = PluginRegistry::discover(None, Some(&project_dir))
        .expect("discovery must succeed with structured warnings");

    assert!(
        registry.plugin("project.good.sibling").is_some(),
        "valid sibling plugin must still load"
    );
    assert!(
        registry.platform_preset("good-sibling-preset").is_some(),
        "valid sibling preset must still load"
    );
    assert!(
        registry.plugin("escaped.plugin").is_none(),
        "symlink-escaped plugin must NOT load"
    );
    assert!(
        registry.plugin("escaped.dir.plugin").is_none(),
        "symlink-escaped dir plugin must NOT load"
    );

    let codes: Vec<PluginWarningCode> = registry.warnings().iter().map(|w| w.code).collect();
    assert!(
        codes.contains(&PluginWarningCode::ManifestTooLarge),
        "missing ManifestTooLarge warning in {codes:?}"
    );
    assert!(
        codes.contains(&PluginWarningCode::NestingTooDeep),
        "missing NestingTooDeep warning in {codes:?}"
    );
    assert!(
        codes.contains(&PluginWarningCode::MalformedManifest),
        "missing MalformedManifest warning in {codes:?}"
    );
    assert!(
        codes.contains(&PluginWarningCode::InvalidManifest),
        "missing InvalidManifest warning in {codes:?}"
    );
    #[cfg(unix)]
    assert!(
        codes.contains(&PluginWarningCode::PathTraversal),
        "missing PathTraversal warning in {codes:?}"
    );

    // Explicit `..` traversal in project_dir or config_dir is rejected outright.
    let bad_dir = tmp.path().join("project").join("..").join("escape");
    assert!(
        PluginRegistry::discover(None, Some(&bad_dir)).is_err(),
        "path traversal in project_dir must be rejected"
    );
    assert!(
        PluginRegistry::discover_with_limits(
            Some(&bad_dir),
            None,
            PluginParseLimits::default(),
        )
        .is_err(),
        "path traversal in global config_dir must be rejected"
    );
}
