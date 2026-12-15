use std::collections::BTreeMap;
use std::fs;

use tempfile::TempDir;
use zonda_doc::{ColorRgba, Project, Variable, VariableId, VariableType, VariableValue};
use zonda_plugin::{
    BRAND_KIT_EXT_NAMESPACE, BRAND_KIT_LOGO_VARIABLE_ID, BRAND_KIT_VOICE_NOTES_VARIABLE_ID,
    BUILTIN_BRAND_KIT_STUDIO_ID, BrandKitManifest, PLUGIN_MANIFEST_SCHEMA_VERSION, PluginError,
    PluginRegistry, brand_kit_color_variable_id, read_applied_brand_kit,
    resolve_brand_kit_logo_path,
};
use zonda_proto::Command;

fn minimal_kit(id: &str, primary: ColorRgba) -> BrandKitManifest {
    BrandKitManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: id.to_string(),
        name: format!("Kit {id}"),
        version: "1.0.0".to_string(),
        description: None,
        palette: BTreeMap::from([("primary".to_string(), primary)]),
        typography: BTreeMap::new(),
        font_sizes: BTreeMap::new(),
        logo_path: None,
        voice_notes: None,
    }
}

#[test]
fn rejects_unknown_brand_kit_and_existing_variable_type_mismatch() {
    let registry = PluginRegistry::discover(None, None).expect("discover builtins");
    let mut project = Project::new("Edge Project", "2026-12-15T00:00:00Z").expect("project");

    assert!(matches!(
        registry.apply_brand_kit_commands("nonexistent.brand", &project),
        Err(PluginError::BrandKitNotFound { .. })
    ));

    // Pre-define `color.primary` with wrong type (`String` instead of `Color`).
    let primary_id = brand_kit_color_variable_id("primary").expect("id");
    project.variables.insert(
        primary_id.clone(),
        Variable {
            id: primary_id,
            name: None,
            value: VariableValue::String("wrong-type".to_string()),
            ext: BTreeMap::new(),
        },
    );

    assert!(matches!(
        registry.apply_brand_kit_commands(BUILTIN_BRAND_KIT_STUDIO_ID, &project),
        Err(PluginError::VariableTypeMismatch {
            expected: VariableType::Color,
            actual: VariableType::String,
            ..
        })
    ));
}

#[test]
fn switching_to_brand_kit_without_logo_or_voice_clears_existing_tokens_and_omits_when_absent() {
    let kit_without_optionals = minimal_kit("minimal.kit", ColorRgba::from_u8(10, 20, 30, 255));
    let empty_project = Project::new("Empty", "2026-12-15T00:00:00Z").expect("project");

    // When asset.logo / voice.notes do not exist, minimal kit does not create empty tokens.
    let cmds_empty = kit_without_optionals
        .apply_commands("minimal.kit", &empty_project)
        .expect("apply on empty");
    assert_eq!(cmds_empty.len(), 2, "only color.primary + SetProjectExt");

    // When asset.logo and voice.notes already exist (from a previous Brand Kit), switching to a
    // minimal kit clears them via SetVariable so Undo restores them cleanly.
    let mut populated = empty_project;
    let logo_id = VariableId::new(BRAND_KIT_LOGO_VARIABLE_ID).expect("logo id");
    let voice_id = VariableId::new(BRAND_KIT_VOICE_NOTES_VARIABLE_ID).expect("voice id");
    populated.variables.insert(
        logo_id.clone(),
        Variable {
            id: logo_id.clone(),
            name: Some("Old Logo".to_string()),
            value: VariableValue::String("assets/old-logo.png".to_string()),
            ext: BTreeMap::new(),
        },
    );
    populated.variables.insert(
        voice_id.clone(),
        Variable {
            id: voice_id.clone(),
            name: Some("Old Voice".to_string()),
            value: VariableValue::String("Old voice notes".to_string()),
            ext: BTreeMap::new(),
        },
    );

    let cmds_clear = kit_without_optionals
        .apply_commands("minimal.kit", &populated)
        .expect("apply on populated");
    assert!(cmds_clear.iter().any(|cmd| matches!(
        cmd,
        Command::SetVariable { variable_id, value: VariableValue::String(s), .. }
        if variable_id == &logo_id && s.is_empty()
    )));
    assert!(cmds_clear.iter().any(|cmd| matches!(
        cmd,
        Command::SetVariable { variable_id, value: VariableValue::String(s), .. }
        if variable_id == &voice_id && s.is_empty()
    )));
}

#[test]
fn read_applied_brand_kit_and_logo_resolution_handle_edge_cases() {
    let mut project = Project::new("Ext Check", "2026-12-15T00:00:00Z").expect("project");
    assert_eq!(read_applied_brand_kit(&project).expect("absent ok"), None);

    project.ext.insert(
        BRAND_KIT_EXT_NAMESPACE.to_string(),
        serde_json::json!({ "tampered": true }),
    );
    assert!(
        read_applied_brand_kit(&project).is_err(),
        "tampered ext payload must fail strict validation"
    );

    let tmp = TempDir::new().expect("tempdir");
    let root = tmp.path().join("pack");
    fs::create_dir_all(root.join("assets")).expect("create assets");
    let logo_file = root.join("assets").join("brand.png");
    fs::write(&logo_file, b"png-data").expect("write logo");

    let resolved = resolve_brand_kit_logo_path(&root, "assets/brand.png").expect("valid logo");
    assert_eq!(resolved, fs::canonicalize(&logo_file).expect("canonical"));

    assert!(matches!(
        resolve_brand_kit_logo_path(&root, "../outside.png"),
        Err(PluginError::PathTraversal { .. })
    ));
    assert!(matches!(
        resolve_brand_kit_logo_path(&root, "assets"),
        Err(PluginError::InvalidField {
            field: "brand_kit.logo_path",
            ..
        })
    ));

    #[cfg(unix)]
    {
        let outside = tmp.path().join("secret.png");
        fs::write(&outside, b"secret").expect("write outside");
        std::os::unix::fs::symlink(&outside, root.join("assets").join("escape.png"))
            .expect("symlink escape");
        assert!(matches!(
            resolve_brand_kit_logo_path(&root, "assets/escape.png"),
            Err(PluginError::PathTraversal { .. })
        ));
    }
}
