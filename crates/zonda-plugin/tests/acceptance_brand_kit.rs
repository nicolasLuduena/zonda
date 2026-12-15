use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use tempfile::TempDir;
use zonda_doc::{ColorRgba, Project, Variable, VariableId, VariableValue};
use zonda_plugin::{
    AppliedBrandKitMetadata, BRAND_KIT_EXT_NAMESPACE, BRAND_KIT_LOGO_VARIABLE_ID,
    BRAND_KIT_MANIFEST_FILE_NAME, BRAND_KIT_VOICE_NOTES_VARIABLE_ID, BUILTIN_BRAND_KIT_COBALT_ID,
    BUILTIN_BRAND_KIT_STUDIO_ID, BUILTIN_BRAND_KITS_PLUGIN_ID, BrandKitManifest,
    DEFAULT_MAX_PLUGIN_MANIFEST_BYTES, DEFAULT_MAX_PLUGIN_MANIFEST_DEPTH,
    MAX_BRAND_VOICE_NOTES_BYTES, PLUGIN_MANIFEST_SCHEMA_VERSION, PLUGINS_DIR_NAME, PluginError,
    PluginRegistry, PluginSource, PluginWarningCode, brand_kit_color_variable_id,
    brand_kit_font_size_variable_id, brand_kit_font_variable_id, parse_hex_color,
    read_applied_brand_kit, validate_brand_logo_path,
};
use zonda_proto::Command;

fn write_json(path: &Path, json: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dir");
    }
    fs::write(path, json).expect("write json");
}

#[test]
fn discovers_builtin_brand_kits_and_honors_global_and_project_local_precedence() {
    let builtin_only = PluginRegistry::discover(None, None).expect("discover builtins");
    assert!(
        builtin_only.warnings().is_empty(),
        "builtin discovery should emit zero warnings: {:?}",
        builtin_only.warnings()
    );

    let studio = builtin_only
        .brand_kit(BUILTIN_BRAND_KIT_STUDIO_ID)
        .expect("studio ember built-in brand kit");
    assert_eq!(studio.source, PluginSource::BuiltIn);
    assert_eq!(studio.plugin_id, BUILTIN_BRAND_KITS_PLUGIN_ID);
    assert!(studio.brand_kit.palette.contains_key("primary"));
    assert!(studio.brand_kit.typography.contains_key("heading"));
    assert!(studio.brand_kit.logo_path.is_some());
    assert!(studio.brand_kit.voice_notes.is_some());

    let cobalt = builtin_only
        .brand_kit(BUILTIN_BRAND_KIT_COBALT_ID)
        .expect("cobalt signal built-in brand kit");
    assert_eq!(cobalt.source, PluginSource::BuiltIn);
    assert_ne!(
        studio.brand_kit.palette.get("primary"),
        cobalt.brand_kit.palette.get("primary"),
        "starter Brand Kits must have distinct primary colors"
    );

    let tmp = TempDir::new().expect("tempdir");
    let global_cfg = tmp.path().join("global-cfg");
    let project_dir = tmp.path().join("project");

    // Global overrides studio-ember using hex colors and adds a custom global kit via `<plugins>/<name>.json`.
    write_json(
        &global_cfg
            .join(PLUGINS_DIR_NAME)
            .join("studio-override.json"),
        &format!(
            r##"{{
                "schema_version": {PLUGIN_MANIFEST_SCHEMA_VERSION},
                "id": "{BUILTIN_BRAND_KIT_STUDIO_ID}",
                "name": "Global Ember Override",
                "version": "1.1.0",
                "palette": {{
                    "primary": "#11AA22",
                    "accent": "#223344CC"
                }},
                "typography": {{
                    "heading": "Montserrat",
                    "body": "Open Sans"
                }},
                "font_sizes": {{
                    "heading": 64.0
                }},
                "logo_path": "logos/global-mark.png",
                "voice_notes": "Global brand voice tone."
            }}"##
        ),
    );
    write_json(
        &global_cfg.join(PLUGINS_DIR_NAME).join("acme-global.json"),
        &format!(
            r##"{{
                "schema_version": {PLUGIN_MANIFEST_SCHEMA_VERSION},
                "id": "acme.global",
                "name": "Acme Global",
                "version": "1.0.0",
                "palette": {{
                    "primary": "#FF6600"
                }},
                "typography": {{
                    "heading": "Plus Jakarta Sans"
                }}
            }}"##
        ),
    );

    // Project-local overrides studio-ember via `<plugins>/<pack>/brand-kit.json`.
    let local_pack_dir = project_dir.join(PLUGINS_DIR_NAME).join("campaign-brand");
    fs::create_dir_all(local_pack_dir.join("assets")).expect("create pack assets");
    fs::write(local_pack_dir.join("assets").join("mark.png"), b"png-stub").expect("write logo");
    write_json(
        &local_pack_dir.join(BRAND_KIT_MANIFEST_FILE_NAME),
        &format!(
            r##"{{
                "schema_version": {PLUGIN_MANIFEST_SCHEMA_VERSION},
                "id": "{BUILTIN_BRAND_KIT_STUDIO_ID}",
                "name": "Project Local Campaign Brand",
                "version": "2.0.0",
                "palette": {{
                    "primary": "#00D4AA",
                    "background": {{ "r": 0.05, "g": 0.05, "b": 0.10, "a": 1.0 }}
                }},
                "typography": {{
                    "heading": "Fraunces",
                    "body": "Inter"
                }},
                "logo_path": "assets/mark.png",
                "voice_notes": "Playful, concise, bilingual-friendly campaign voice."
            }}"##
        ),
    );

    // Global-only view sees global override.
    let global_view =
        PluginRegistry::discover(Some(&global_cfg), None).expect("discover global view");
    assert!(global_view.warnings().is_empty());
    let g_studio = global_view
        .brand_kit(BUILTIN_BRAND_KIT_STUDIO_ID)
        .expect("global studio");
    assert_eq!(g_studio.source, PluginSource::Global);
    assert_eq!(
        g_studio.brand_kit.palette.get("primary"),
        Some(&parse_hex_color("#11AA22").expect("hex"))
    );
    assert_eq!(
        g_studio.brand_kit.palette.get("accent"),
        Some(&parse_hex_color("#223344CC").expect("hex rgba"))
    );

    // Merged view gives project-local highest precedence while retaining global and built-in siblings.
    let merged = PluginRegistry::discover(Some(&global_cfg), Some(&project_dir))
        .expect("discover merged");
    assert!(
        merged.warnings().is_empty(),
        "valid manifests should emit zero warnings: {:?}",
        merged.warnings()
    );
    let p_studio = merged
        .brand_kit(BUILTIN_BRAND_KIT_STUDIO_ID)
        .expect("project-local studio");
    assert_eq!(p_studio.source, PluginSource::ProjectLocal);
    assert_eq!(p_studio.brand_kit.name, "Project Local Campaign Brand");
    assert_eq!(
        p_studio.brand_kit.palette.get("primary"),
        Some(&parse_hex_color("#00D4AA").expect("hex"))
    );
    assert_eq!(
        merged
            .brand_kit("acme.global")
            .expect("global sibling retained")
            .source,
        PluginSource::Global
    );
    assert_eq!(
        merged
            .brand_kit(BUILTIN_BRAND_KIT_COBALT_ID)
            .expect("builtin sibling retained")
            .source,
        PluginSource::BuiltIn
    );
}

#[test]
fn applying_brand_kit_emits_define_and_set_commands_without_mutating_doc() {
    let registry = PluginRegistry::discover(None, None).expect("discover builtins");
    let mut project = Project::new("Brand Kit Apply", "2026-12-15T00:00:00Z").expect("new project");

    // Pre-populate `color.primary` with unrelated `ext` metadata to verify SetVariable preserves it.
    let primary_id = brand_kit_color_variable_id("primary").expect("primary id");
    let mut custom_ext = BTreeMap::new();
    custom_ext.insert(
        "org.example.custom".to_string(),
        serde_json::json!({ "keep": true }),
    );
    project.variables.insert(
        primary_id.clone(),
        Variable {
            id: primary_id.clone(),
            name: Some("Existing Primary".to_string()),
            value: VariableValue::Color(ColorRgba::from_u8(1, 2, 3, 255)),
            ext: custom_ext,
        },
    );

    let before_json = project.to_json_pretty().expect("serialize before");
    let commands = registry
        .apply_brand_kit_commands(BUILTIN_BRAND_KIT_STUDIO_ID, &project)
        .expect("apply commands");
    let tx = registry
        .build_apply_brand_kit_transaction(BUILTIN_BRAND_KIT_STUDIO_ID, &project)
        .expect("build transaction");
    tx.validate().expect("valid transaction");
    assert_eq!(tx.commands, commands);

    // `zonda-plugin` must NEVER mutate `project` directly (ADR-0001).
    assert_eq!(project.to_json_pretty().expect("serialize after"), before_json);

    // `color.primary` already existed -> must emit `SetVariable` preserving `org.example.custom`
    // while adding `zonda.brand_kit`.
    let set_primary = commands
        .iter()
        .find_map(|cmd| match cmd {
            Command::SetVariable {
                variable_id,
                value,
                ext,
            } if variable_id == &primary_id => Some((value, ext)),
            _ => None,
        })
        .expect("expected SetVariable for pre-existing color.primary");
    assert_eq!(
        *set_primary.0,
        VariableValue::Color(ColorRgba::from_u8(230, 45, 58, 255))
    );
    let updated_ext = set_primary.1.as_ref().expect("merged ext present");
    assert_eq!(
        updated_ext.get("org.example.custom"),
        Some(&serde_json::json!({ "keep": true }))
    );
    assert_eq!(
        updated_ext
            .get(BRAND_KIT_EXT_NAMESPACE)
            .and_then(|v| v.get("brand_kit_id"))
            .and_then(|v| v.as_str()),
        Some(BUILTIN_BRAND_KIT_STUDIO_ID)
    );

    // New tokens (`font.heading`, `font_size.heading`, `asset.logo`, `voice.notes`) emit `DefineVariable`.
    let heading_font_id = brand_kit_font_variable_id("heading").expect("font.heading");
    let heading_size_id = brand_kit_font_size_variable_id("heading").expect("font_size.heading");
    let logo_id = VariableId::new(BRAND_KIT_LOGO_VARIABLE_ID).expect("asset.logo");
    let voice_id = VariableId::new(BRAND_KIT_VOICE_NOTES_VARIABLE_ID).expect("voice.notes");

    for expected_id in [&heading_font_id, &heading_size_id, &logo_id, &voice_id] {
        assert!(
            commands.iter().any(|cmd| matches!(
                cmd,
                Command::DefineVariable { variable } if &variable.id == expected_id
            )),
            "expected DefineVariable for `{expected_id}`"
        );
    }

    // Final command sets `Project.ext["zonda.brand_kit"]` with valid `AppliedBrandKitMetadata`.
    match commands.last() {
        Some(Command::SetProjectExt {
            namespace,
            value: Some(val),
        }) => {
            assert_eq!(namespace, BRAND_KIT_EXT_NAMESPACE);
            let mut probe_project = project.clone();
            probe_project.ext.insert(namespace.clone(), val.clone());
            let meta: AppliedBrandKitMetadata = read_applied_brand_kit(&probe_project)
                .expect("read applied brand kit")
                .expect("metadata present");
            assert_eq!(meta.brand_kit_id, BUILTIN_BRAND_KIT_STUDIO_ID);
            assert_eq!(meta.plugin_id, BUILTIN_BRAND_KITS_PLUGIN_ID);
            assert!(meta.bound_variables.contains(&"color.primary".to_string()));
            assert!(meta.bound_variables.contains(&"font.heading".to_string()));
            assert!(meta.bound_variables.contains(&"asset.logo".to_string()));
            assert!(meta.bound_variables.contains(&"voice.notes".to_string()));
        }
        other => panic!("expected final SetProjectExt command, got {other:?}"),
    }
}

#[test]
fn adversarial_brand_kit_manifests_reject_traversal_bounds_and_invalid_fields_without_panicking() {
    // Direct logo path traversal rejections.
    for bad_logo in [
        "../secret.png",
        "assets/../../etc/passwd",
        "/etc/passwd",
        "~/logo.png",
        r"assets\..\secret.png",
        r"assets\logo.png",
        "C:/Windows/logo.png",
        "./logo.png",
        "assets//logo.png",
        "assets/logo.png/",
    ] {
        assert!(
            matches!(
                validate_brand_logo_path(bad_logo),
                Err(PluginError::PathTraversal { .. })
            ),
            "expected PathTraversal for `{bad_logo}`"
        );
    }

    // Oversized & deeply nested direct parsing checks.
    let oversized = format!(
        r##"{{"schema_version":1,"id":"big.kit","name":"Big","version":"1.0.0","palette":{{"primary":"#FF0000"}},"voice_notes":"{}"}}"##,
        "v".repeat(DEFAULT_MAX_PLUGIN_MANIFEST_BYTES + 1024)
    );
    assert!(matches!(
        BrandKitManifest::from_json_bytes(oversized.as_bytes()),
        Err(PluginError::ManifestTooLarge { .. })
    ));

    let deep = format!(
        "{}{}",
        "{".repeat(DEFAULT_MAX_PLUGIN_MANIFEST_DEPTH + 8),
        "}".repeat(DEFAULT_MAX_PLUGIN_MANIFEST_DEPTH + 8)
    );
    assert!(matches!(
        BrandKitManifest::from_json_str(&deep),
        Err(PluginError::NestingTooDeep { .. })
    ));

    // Voice notes cap and NUL rejection.
    let huge_voice = format!(
        r##"{{"schema_version":1,"id":"huge.voice","name":"Huge","version":"1.0.0","palette":{{"primary":"#FF0000"}},"voice_notes":"{}"}}"##,
        "a".repeat(MAX_BRAND_VOICE_NOTES_BYTES + 1)
    );
    assert!(matches!(
        BrandKitManifest::from_json_str(&huge_voice),
        Err(PluginError::InvalidField {
            field: "brand_kit.voice_notes",
            ..
        })
    ));

    // Disk discovery with hostile Brand Kit files in `<project>/plugins/` produces structured warnings
    // while valid sibling and built-in Brand Kits remain available.
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = tmp.path().join("hostile-project");
    let plugins_dir = project_dir.join(PLUGINS_DIR_NAME);
    fs::create_dir_all(&plugins_dir).expect("create plugins dir");

    // 1. Oversized brand-kit.json inside pack subdir.
    write_json(
        &plugins_dir
            .join("01-oversized")
            .join(BRAND_KIT_MANIFEST_FILE_NAME),
        &oversized,
    );

    // 2. Deeply nested brand-kit.json.
    write_json(
        &plugins_dir
            .join("02-deep")
            .join(BRAND_KIT_MANIFEST_FILE_NAME),
        &deep,
    );

    // 3. Malformed JSON brand-kit.json.
    write_json(
        &plugins_dir
            .join("03-malformed")
            .join(BRAND_KIT_MANIFEST_FILE_NAME),
        "{not valid json",
    );

    // 4. Path-traversing logo_path in direct `.json` file.
    write_json(
        &plugins_dir.join("04-traversal-logo.json"),
        r##"{
            "schema_version": 1,
            "id": "bad.logo.traversal",
            "name": "Bad Logo",
            "version": "1.0.0",
            "palette": { "primary": "#FF0000" },
            "logo_path": "../../etc/passwd"
        }"##,
    );

    // 5. Invalid hex color / empty palette.
    write_json(
        &plugins_dir.join("05-empty-palette.json"),
        r##"{
            "schema_version": 1,
            "id": "bad.empty.palette",
            "name": "Empty Palette",
            "version": "1.0.0",
            "palette": {}
        }"##,
    );
    write_json(
        &plugins_dir.join("06-bad-hex.json"),
        r##"{
            "schema_version": 1,
            "id": "bad.hex",
            "name": "Bad Hex",
            "version": "1.0.0",
            "palette": { "primary": "#ZZZZZZ" }
        }"##,
    );

    // 6. Symlink escaping pack boundary for `logo_path` (Unix).
    #[cfg(unix)]
    {
        let secret = tmp.path().join("outside-logo.png");
        fs::write(&secret, b"secret-bytes").expect("write outside secret");
        let escape_pack = plugins_dir.join("07-symlink-logo");
        fs::create_dir_all(&escape_pack).expect("create escape pack");
        std::os::unix::fs::symlink(&secret, escape_pack.join("logo.png"))
            .expect("create escaping logo symlink");
        write_json(
            &escape_pack.join(BRAND_KIT_MANIFEST_FILE_NAME),
            r##"{
                "schema_version": 1,
                "id": "bad.symlink.logo",
                "name": "Symlink Escape Logo",
                "version": "1.0.0",
                "palette": { "primary": "#00FF00" },
                "logo_path": "logo.png"
            }"##,
        );

        let dangling_pack = plugins_dir.join("08-dangling-logo");
        fs::create_dir_all(&dangling_pack).expect("create dangling pack");
        std::os::unix::fs::symlink(
            tmp.path().join("does-not-exist.png"),
            dangling_pack.join("logo.png"),
        )
        .expect("create dangling logo symlink");
        write_json(
            &dangling_pack.join(BRAND_KIT_MANIFEST_FILE_NAME),
            r##"{
                "schema_version": 1,
                "id": "bad.dangling.logo",
                "name": "Dangling Logo",
                "version": "1.0.0",
                "palette": { "primary": "#00FF00" },
                "logo_path": "logo.png"
            }"##,
        );
    }

    // 7. Valid sibling Brand Kit must STILL load cleanly!
    write_json(
        &plugins_dir
            .join("09-valid-pack")
            .join(BRAND_KIT_MANIFEST_FILE_NAME),
        r##"{
            "schema_version": 1,
            "id": "good.sibling.brand",
            "name": "Good Sibling Brand",
            "version": "1.0.0",
            "palette": { "primary": "#22CC66" },
            "typography": { "heading": "Inter" },
            "voice_notes": "Clear and reliable."
        }"##,
    );

    let registry = PluginRegistry::discover(None, Some(&project_dir))
        .expect("discovery must succeed with structured warnings");

    assert!(registry.brand_kit("good.sibling.brand").is_some());
    assert!(registry.brand_kit(BUILTIN_BRAND_KIT_STUDIO_ID).is_some());
    assert!(registry.brand_kit("bad.logo.traversal").is_none());
    assert!(registry.brand_kit("bad.empty.palette").is_none());
    assert!(registry.brand_kit("bad.hex").is_none());
    assert!(registry.brand_kit("bad.symlink.logo").is_none());
    assert!(registry.brand_kit("bad.dangling.logo").is_none());

    let codes: Vec<PluginWarningCode> = registry.warnings().iter().map(|w| w.code).collect();
    assert!(codes.contains(&PluginWarningCode::ManifestTooLarge));
    assert!(codes.contains(&PluginWarningCode::NestingTooDeep));
    assert!(codes.contains(&PluginWarningCode::MalformedManifest));
    assert!(codes.contains(&PluginWarningCode::InvalidManifest));
    assert!(codes.contains(&PluginWarningCode::PathTraversal));
}
