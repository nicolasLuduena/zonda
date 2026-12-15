use std::fs;
use std::path::Path;

use tempfile::TempDir;
use zonda_doc::{init_project_in_dir, save_project_dir};
use zonda_plugin::{
    DEFAULT_MAX_SKILL_BYTES, GlobalSkillsState, MarkdownSkill, PLUGINS_DIR_NAME, PluginError,
    PluginParseLimits, PluginRegistry, PluginWarningCode, SKILL_ID_HOOK_WRITER, SKILLS_DIR_NAME,
    SKILLS_EXT_NAMESPACE, SKILLS_STATE_FILE_NAME, SkillSource, validate_skill_id,
};

fn write_file(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent");
    }
    fs::write(path, content).expect("write file");
}

#[test]
fn parses_crlf_block_tags_quoted_scalars_and_filename_independent_id_override() {
    let raw = "---\r\n# Comment line\r\nid: hook-writer\r\nname: \"Hook: \\\"Special\\\" Writer\"\r\ndescription: 'It''s a crisp hook builder'\r\nversion: 1.2.3\r\nlocale: es-AR\r\ntags:\r\n  - hooks\r\n  - \"social-media\"\r\n---\r\n\r\n# Ignored Heading Because Frontmatter Name Wins\r\n\r\nWrite sharp hooks.\r\n";
    let skill = MarkdownSkill::parse_str(raw, Some("different-filename")).expect("parse crlf skill");
    assert_eq!(skill.id, SKILL_ID_HOOK_WRITER);
    assert_eq!(skill.name, "Hook: \"Special\" Writer");
    assert_eq!(
        skill.description.as_deref(),
        Some("It's a crisp hook builder")
    );
    assert_eq!(skill.version.as_deref(), Some("1.2.3"));
    assert_eq!(skill.locale.as_deref(), Some("es-AR"));
    assert_eq!(skill.tags, vec!["hooks", "social-media"]);
    assert!(skill.body.contains("Write sharp hooks."));

    // Filename does not need to match skill ID when frontmatter declares `id: hook-writer`.
    let tmp = TempDir::new().expect("tempdir");
    let cfg = tmp.path().join("cfg");
    write_file(
        &cfg.join(SKILLS_DIR_NAME).join("custom-override-filename.md"),
        raw,
    );
    let registry = PluginRegistry::discover(Some(&cfg), None).expect("discover");
    assert!(registry.warnings().is_empty());
    let resolved = registry.skill(SKILL_ID_HOOK_WRITER).expect("hook-writer");
    assert_eq!(resolved.source, SkillSource::Global);
    assert_eq!(resolved.skill.name, "Hook: \"Special\" Writer");
}

#[test]
fn rejects_malformed_frontmatter_unknown_keys_duplicate_keys_and_empty_body() {
    // Unknown key rejected (prevents silent typos like `skill_id:`).
    let unknown_key = "---\nskill_id: typo\n---\n\nBody.\n";
    assert!(matches!(
        MarkdownSkill::parse_str(unknown_key, Some("fallback")),
        Err(PluginError::MalformedSkill { .. })
    ));

    // Duplicate key rejected.
    let dup_key = "---\nid: a\nid: b\n---\n\nBody.\n";
    assert!(matches!(
        MarkdownSkill::parse_str(dup_key, None),
        Err(PluginError::MalformedSkill { .. })
    ));

    // Unclosed quote rejected.
    let unclosed_quote = "---\nid: a\nname: \"unterminated\n---\n\nBody.\n";
    assert!(matches!(
        MarkdownSkill::parse_str(unclosed_quote, None),
        Err(PluginError::MalformedSkill { .. })
    ));

    // Unclosed inline list rejected.
    let unclosed_list = "---\nid: a\ntags: [one, two\n---\n\nBody.\n";
    assert!(matches!(
        MarkdownSkill::parse_str(unclosed_list, None),
        Err(PluginError::MalformedSkill { .. })
    ));

    // Empty body rejected.
    let empty_body = "---\nid: empty-body\nname: Empty\n---\n   \n\t\n";
    assert!(matches!(
        MarkdownSkill::parse_str(empty_body, None),
        Err(PluginError::InvalidField {
            field: "skill.body",
            ..
        })
    ));

    // NUL byte rejected.
    let nul_input = "# Bad\0Skill\n\nBody.";
    assert!(matches!(
        MarkdownSkill::parse_bytes(nul_input.as_bytes(), Some("bad"), DEFAULT_MAX_SKILL_BYTES),
        Err(PluginError::MalformedSkill { .. })
    ));

    // Invalid skill IDs rejected.
    for bad_id in ["", "../x", "a/b", "a\\b", ".hidden", "trail.", "has space"] {
        assert!(
            validate_skill_id(bad_id).is_err(),
            "expected `{bad_id}` to be rejected"
        );
    }
}

#[test]
fn malformed_global_state_and_project_ext_and_max_files_emit_warnings_without_failing_discovery() {
    let tmp = TempDir::new().expect("tempdir");
    let cfg = tmp.path().join("cfg");
    let (project_dir, mut project) =
        init_project_in_dir(&tmp.path().join("proj"), "Proj", "2026-12-15T00:00:00Z")
            .expect("init project");

    // Corrupt `skills-state.json`.
    write_file(&cfg.join(SKILLS_STATE_FILE_NAME), "{not valid json");

    // Corrupt `ext["zonda.skills"]` in `zonda.json` (same id in both disabled and enabled).
    project.ext.insert(
        SKILLS_EXT_NAMESPACE.to_string(),
        serde_json::json!({
            "disabled": ["hook-writer"],
            "enabled": ["hook-writer"]
        }),
    );
    let _ = save_project_dir(&project_dir, &project).expect("save corrupt ext");

    // Exceed `max_files` inside `<project>/plugins/skills/`.
    let skills_dir = project_dir.join(PLUGINS_DIR_NAME).join(SKILLS_DIR_NAME);
    for idx in 0..4 {
        write_file(
            &skills_dir.join(format!("skill-{idx}.md")),
            &format!("# Skill {idx}\n\nInstructions {idx}.\n"),
        );
    }

    let limits = PluginParseLimits {
        max_files: 2,
        ..PluginParseLimits::default()
    };
    let registry =
        PluginRegistry::discover_with_limits(Some(&cfg), Some(&project_dir), limits)
            .expect("discovery stays non-fatal on bad state and too many files");

    let codes: Vec<PluginWarningCode> = registry.warnings().iter().map(|w| w.code).collect();
    assert!(codes.contains(&PluginWarningCode::TooManyFiles));
    assert!(codes.contains(&PluginWarningCode::MalformedSkill));
    assert!(codes.contains(&PluginWarningCode::InvalidSkill));
    // All 4 builtins still present and enabled when corrupt state files are ignored.
    assert!(registry.active_skill(SKILL_ID_HOOK_WRITER).is_some());
}

#[cfg(unix)]
#[test]
fn symlinked_skills_directory_and_skills_state_file_are_rejected() {
    let tmp = TempDir::new().expect("tempdir");
    let cfg = tmp.path().join("cfg");
    let outside_dir = tmp.path().join("outside-skills");
    write_file(
        &outside_dir.join("escape.md"),
        "---\nid: escaped\n---\n\nShould not load.\n",
    );
    fs::create_dir_all(&cfg).expect("mkdir cfg");
    std::os::unix::fs::symlink(&outside_dir, cfg.join(SKILLS_DIR_NAME))
        .expect("symlink global skills dir");

    let outside_state = tmp.path().join("outside-state.json");
    write_file(
        &outside_state,
        r#"{"schema_version":1,"disabled":["hook-writer"]}"#,
    );
    std::os::unix::fs::symlink(&outside_state, cfg.join(SKILLS_STATE_FILE_NAME))
        .expect("symlink skills-state.json");

    let registry = PluginRegistry::discover(Some(&cfg), None).expect("discover");
    assert!(registry.skill("escaped").is_none());
    assert!(
        registry.active_skill(SKILL_ID_HOOK_WRITER).is_some(),
        "symlinked outside skills-state.json must not be trusted"
    );
    let traversal_count = registry
        .warnings()
        .iter()
        .filter(|w| w.code == PluginWarningCode::PathTraversal)
        .count();
    assert!(
        traversal_count >= 2,
        "expected PathTraversal warnings for both symlinked skills/ dir and skills-state.json, got {:?}",
        registry.warnings()
    );

    // Direct save also refuses overwriting a symlinked `skills-state.json`.
    let state = GlobalSkillsState::empty();
    assert!(matches!(
        state.save(&cfg),
        Err(PluginError::PathTraversal { .. })
    ));
}
