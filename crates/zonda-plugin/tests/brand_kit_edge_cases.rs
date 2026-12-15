use std::collections::BTreeMap;
use std::fs;

use tempfile::TempDir;
use zonda_doc::{ColorRgba, Project, Variable, VariableId, VariableType, VariableValue};
use zonda_plugin::{
    BRAND_KIT_EXT_NAMESPACE, BRAND_KIT_LOGO_VARIABLE_ID, BRAND_KIT_VOICE_NOTES_VARIABLE_ID,
    BUILTIN_BRAND_KIT_STUDIO_ID, BrandKitManifest, PLUGIN_MANIFEST_SCHEMA_VERSION, PluginError,
    PluginRegistry, brand_kit_color_variable_id, brand_kit_font_size_variable_id,
    brand_kit_font_variable_id, parse_hex_color, read_applied_brand_kit,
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

#[test]
fn switching_between_disjoint_brand_kits_detaches_omitted_tokens_and_rejects_signed_hex() {
    // Strict hex parsing must reject leading '+' or '-' signs accepted by from_str_radix.
    for bad_hex in ["#+f+f+f", "#+1+2+3", "#-10000", "#12345g", "#12345"] {
        assert!(
            parse_hex_color(bad_hex).is_err(),
            "hex color `{bad_hex}` must be rejected"
        );
    }

    let kit_a = BrandKitManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: "brand.alpha".to_string(),
        name: "Alpha Brand".to_string(),
        version: "1.0.0".to_string(),
        description: None,
        palette: BTreeMap::from([
            ("primary".to_string(), ColorRgba::from_u8(200, 30, 30, 255)),
            (
                "highlight".to_string(),
                ColorRgba::from_u8(255, 210, 0, 255),
            ),
        ]),
        typography: BTreeMap::from([
            ("heading".to_string(), "Inter".to_string()),
            ("display".to_string(), "Playfair Display".to_string()),
        ]),
        font_sizes: BTreeMap::from([
            ("heading".to_string(), 56.0),
            ("caption".to_string(), 14.0),
        ]),
        logo_path: Some("assets/alpha-logo.png".to_string()),
        voice_notes: Some("Alpha bold voice.".to_string()),
    };

    // Simulate state after applying Kit A (including an unrelated `org.example.custom` ext key on `color.highlight`).
    let mut project = Project::new("Disjoint Switch", "2026-12-15T00:00:00Z").expect("project");
    let cmds_a = kit_a.apply_commands(&kit_a.id, &project).expect("apply a");
    for cmd in cmds_a {
        match cmd {
            Command::DefineVariable { variable } => {
                project.variables.insert(variable.id.clone(), variable);
            }
            Command::SetProjectExt {
                namespace,
                value: Some(val),
            } => {
                project.ext.insert(namespace, val);
            }
            other => panic!("unexpected command for fresh apply: {other:?}"),
        }
    }

    let highlight_id = brand_kit_color_variable_id("highlight").expect("color.highlight");
    let display_font_id = brand_kit_font_variable_id("display").expect("font.display");
    let caption_size_id = brand_kit_font_size_variable_id("caption").expect("font_size.caption");
    let logo_id = VariableId::new(BRAND_KIT_LOGO_VARIABLE_ID).expect("asset.logo");
    let voice_id = VariableId::new(BRAND_KIT_VOICE_NOTES_VARIABLE_ID).expect("voice.notes");

    project
        .variables
        .get_mut(&highlight_id)
        .expect("highlight present")
        .ext
        .insert("org.example.custom".to_string(), serde_json::json!(42));

    // Kit B defines ONLY `primary` and `heading` font — omits highlight, display, caption, logo, voice.
    let kit_b = BrandKitManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: "brand.beta".to_string(),
        name: "Beta Brand".to_string(),
        version: "1.0.0".to_string(),
        description: None,
        palette: BTreeMap::from([("primary".to_string(), ColorRgba::from_u8(20, 80, 240, 255))]),
        typography: BTreeMap::from([("heading".to_string(), "Space Grotesk".to_string())]),
        font_sizes: BTreeMap::new(),
        logo_path: None,
        voice_notes: None,
    };

    let cmds_b = kit_b.apply_commands(&kit_b.id, &project).expect("apply b");

    // `color.highlight`, `font.display`, `font_size.caption` must have `zonda.brand_kit` stripped
    // while retaining their values and any unrelated `ext` entries.
    for omitted_id in [&highlight_id, &display_font_id, &caption_size_id] {
        let updated_ext = cmds_b
            .iter()
            .find_map(|cmd| match cmd {
                Command::SetVariable {
                    variable_id,
                    ext: Some(ext),
                    ..
                } if variable_id == omitted_id => Some(ext),
                _ => None,
            })
            .unwrap_or_else(|| panic!("expected SetVariable detaching omitted `{omitted_id}`"));
        assert!(
            !updated_ext.contains_key(BRAND_KIT_EXT_NAMESPACE),
            "omitted token `{omitted_id}` must not retain stale `{BRAND_KIT_EXT_NAMESPACE}` ext"
        );
        if omitted_id == &highlight_id {
            assert_eq!(
                updated_ext.get("org.example.custom"),
                Some(&serde_json::json!(42)),
                "unrelated ext metadata must be preserved when detaching"
            );
        }
    }

    // `asset.logo` and `voice.notes` must be cleared to "" AND have `zonda.brand_kit` stripped.
    for cleared_id in [&logo_id, &voice_id] {
        let found = cmds_b.iter().find_map(|cmd| match cmd {
            Command::SetVariable {
                variable_id,
                value: VariableValue::String(text),
                ext: Some(ext),
            } if variable_id == cleared_id => Some((text, ext)),
            _ => None,
        });
        let (text, ext) =
            found.unwrap_or_else(|| panic!("expected SetVariable clearing `{cleared_id}`"));
        assert!(text.is_empty());
        assert!(!ext.contains_key(BRAND_KIT_EXT_NAMESPACE));
    }
}
